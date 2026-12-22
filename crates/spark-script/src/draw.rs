//! 2D drawing for scripts: `draw.*` (shapes, sprites, text, transforms), `screen.*`, `Font.load`.
//!
//! Coordinates are virtual pixels: origin top-left, Y down, screen 720 units tall by default.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value};
use spark_core::{Align, Color, FontId, Layer, Light2d, SpriteParams, TextParams, TextureId, Vec2, World};

use crate::convert::*;
use crate::types::{LuaColor, LuaTexture};

/// Handle returned by `Font.load`.
#[derive(Clone, Copy)]
pub(crate) struct LuaFont(pub FontId);

impl UserData for LuaFont {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Font(#{})", this.0.0)));
    }
}

fn color_or_white(v: &Value, what: &str) -> LuaResult<Color> {
    if v.is_nil() { Ok(Color::WHITE) } else { to_color(v, what) }
}

fn to_align(v: &Value, what: &str) -> LuaResult<Align> {
    let s = to_str(v, what)?;
    Align::parse(&s).ok_or_else(|| rt(format!("{what}: unknown alignment '{s}' (use {})", Align::NAMES.join(", "))))
}

/// A 2D vector: `{x, y}`, `{x = .., y = ..}`, `vec3(x, y, _)`, or a number (both components).
fn to_vec2(v: &Value, what: &str) -> LuaResult<Vec2> {
    match v {
        Value::Number(_) | Value::Integer(_) => Ok(Vec2::splat(to_num(v, what)?)),
        _ => Ok(to_vec3(v, what)?.truncate()),
    }
}

/// Text accepts strings and numbers (`draw.text(score, ...)`).
pub(crate) fn to_text(v: &Value, what: &str) -> LuaResult<String> {
    match v {
        Value::String(s) => Ok(s.to_string_lossy()),
        Value::Integer(i) => Ok(i.to_string()),
        Value::Number(n) => Ok(if n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", *n as i64) } else { format!("{n}") }),
        Value::Boolean(b) => Ok(b.to_string()),
        _ => Err(rt(format!("{what}: expected a string or a number, got {}", v.type_name()))),
    }
}

pub(crate) fn texture_of(w: &mut World, v: &Value, what: &str) -> LuaResult<TextureId> {
    match v {
        Value::String(s) => {
            let path = s.to_string_lossy();
            if let Some(hint) = crate::colour_texture_hint(&path) {
                return Err(rt(format!("{what}: {hint}")));
            }
            crate::untimed(|| w.assets.load_texture(path.as_ref())).map_err(|e| rt(format!("{what}: {e}")))
        }
        Value::UserData(ud) => ud
            .borrow::<LuaTexture>()
            .map(|t| t.0)
            .map_err(|_| rt(format!("{what}: expected a Texture or an image path like \"player.png\""))),
        _ => Err(rt(format!("{what}: expected a Texture or an image path like \"player.png\", got {}", v.type_name()))),
    }
}

/// Calls `f(key, value)` for every option; unknown keys are reported with the allowed list.
fn each_opt(opts: &Option<Table>, f: &mut dyn FnMut(&str, &Value) -> LuaResult<bool>, what: &str, allowed: &str) -> LuaResult<()> {
    let Some(t) = opts else { return Ok(()) };
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        if !f(&k, &v)? {
            return Err(rt(format!("{what}: unknown option '{k}' (allowed: {allowed})")));
        }
    }
    Ok(())
}

const SHAPE_KEYS: &str = "align, line";
const SPRITE_KEYS: &str = "w, h, scale, rotation, color, align, flip_x, flip_y, region, grid, frame, frames, fps, filter";
const TEXT_KEYS: &str = "size, color, align, font, width, line_height, shadow";

fn text_params(opts: &Option<Table>, what: &str) -> LuaResult<(TextParams, Option<Color>)> {
    let mut p = TextParams::default();
    let mut shadow = None;
    each_opt(
        opts,
        &mut |k, v| {
            let w = format!("{what} option '{k}'");
            match k {
                "size" => p.size = to_num(v, &w)?,
                "color" => p.color = to_color(v, &w)?,
                "align" => p.align = to_align(v, &w)?,
                "width" => p.width = Some(to_num(v, &w)?),
                "line_height" => p.line_height = to_num(v, &w)?,
                "font" => {
                    let Value::UserData(ud) = v else { return Err(rt(format!("{w}: expected a font from Font.load(...)"))) };
                    p.font = ud.borrow::<LuaFont>().map_err(|_| rt(format!("{w}: expected a font from Font.load(...)")))?.0;
                }
                "shadow" => {
                    shadow = match v {
                        Value::Boolean(true) => Some(Color::rgba(0.0, 0.0, 0.0, 0.6)),
                        Value::Boolean(false) | Value::Nil => None,
                        _ => Some(to_color(v, &w)?),
                    }
                }
                _ => return Ok(false),
            }
            Ok(true)
        },
        what,
        TEXT_KEYS,
    )?;
    if p.size <= 0.0 {
        return Err(rt(format!("{what}: size must be > 0")));
    }
    Ok((p, shadow))
}

fn shape_opts(opts: &Option<Table>, what: &str, default_align: Align) -> LuaResult<(Align, Option<f32>)> {
    let (mut align, mut line) = (default_align, None);
    each_opt(
        opts,
        &mut |k, v| {
            let w = format!("{what} option '{k}'");
            match k {
                "align" => align = to_align(v, &w)?,
                "line" => line = Some(to_num(v, &w)?),
                _ => return Ok(false),
            }
            Ok(true)
        },
        what,
        SHAPE_KEYS,
    )?;
    Ok((align, line))
}

fn sprite(lua: &Lua, (tex, x, y, opts): (Value, Value, Value, Option<Table>)) -> LuaResult<()> {
    let what = "draw.sprite";
    // NaN or infinity would draw garbage: an error names the argument.
    let (x, y) = (to_num(&x, "draw.sprite x")?, to_num(&y, "draw.sprite y")?);
    with(lua, |w| {
        let id = texture_of(w, &tex, what)?;
        let size = w.assets.texture(id).map(|t| (t.width, t.height)).unwrap_or((1, 1));
        let mut p = SpriteParams::default();
        let (mut sw, mut sh) = (None, None);
        let (mut grid, mut frame) = (None, 1.0f32);
        let (mut frames, mut fps) = (Vec::new(), None);
        each_opt(
            &opts,
            &mut |k, v| {
                let wh = format!("{what} option '{k}'");
                match k {
                    "w" => sw = Some(to_num(v, &wh)?),
                    "h" => sh = Some(to_num(v, &wh)?),
                    "scale" => p.scale = to_vec2(v, &wh)?,
                    "rotation" => p.rotation = to_num(v, &wh)?,
                    "color" => p.color = to_color(v, &wh)?,
                    "align" => p.align = to_align(v, &wh)?,
                    "flip_x" => p.flip_x = to_bool(v, &wh)?,
                    "flip_y" => p.flip_y = to_bool(v, &wh)?,
                    "filter" => p.nearest = Some(to_filter(v, &wh)? == spark_core::TextureFilter::Nearest),
                    "region" => {
                        let Value::Table(t) = v else { return Err(rt(format!("{wh}: expected {{x, y, w, h}} in texture pixels"))) };
                        let get = |a: &str, i: i64| -> LuaResult<f32> {
                            let v: Value = t.get(a)?;
                            let v = if v.is_nil() { t.get(i)? } else { v };
                            to_num(&v, &format!("{wh}.{a}"))
                        };
                        p.region = Some([get("x", 1)?, get("y", 2)?, get("w", 3)?, get("h", 4)?]);
                    }
                    "grid" => {
                        let g = to_vec2(v, &wh)?;
                        if g.x < 1.0 || g.y < 1.0 {
                            return Err(rt(format!("{wh}: expected {{columns, rows}}, both >= 1")));
                        }
                        grid = Some((g.x.floor(), g.y.floor()));
                    }
                    "frame" => frame = to_num(v, &wh)?,
                    "frames" => {
                        let Value::Table(t) = v else { return Err(rt(format!("{wh}: expected a list of frame numbers"))) };
                        frames = t.clone().sequence_values::<Value>().map(|v| to_num(&v?, &wh)).collect::<LuaResult<Vec<_>>>()?;
                    }
                    "fps" => fps = Some(non_negative(to_num(v, &wh)?, &wh)?),
                    _ => return Ok(false),
                }
                Ok(true)
            },
            what,
            SPRITE_KEYS,
        )?;
        if fps.is_some() && grid.is_none() {
            return Err(rt(format!("{what}: fps animates the frames of a sprite sheet: give grid = {{ columns, rows }} too")));
        }
        if let (Some(fps), Some((cols, rows))) = (fps, grid) {
            // Plays the listed frames (or all of them) in a loop, by game time.
            let n = if frames.is_empty() { (cols * rows) as usize } else { frames.len() };
            let i = (w.time.elapsed * f64::from(fps)) as usize % n.max(1);
            frame = frames.get(i).copied().unwrap_or(i as f32 + 1.0);
        }
        if let Some((cols, rows)) = grid {
            // Frames are numbered from 1, left to right, top to bottom, and wrap around.
            let count = (cols * rows) as i64;
            let i = ((frame.floor() as i64 - 1).rem_euclid(count)) as f32;
            let (cw, ch) = (size.0 as f32 / cols, size.1 as f32 / rows);
            p.region = Some([(i % cols).floor() * cw, (i / cols).floor() * ch, cw, ch]);
        }
        let [_, _, rw, rh] = p.region.unwrap_or([0.0, 0.0, size.0 as f32, size.1 as f32]);
        p.size = match (sw, sh) {
            (None, None) => None,
            (Some(a), Some(b)) => Some(Vec2::new(a, b)),
            // One side given: keep the aspect ratio.
            (Some(a), None) => Some(Vec2::new(a, a * rh / rw.max(1e-6))),
            (None, Some(b)) => Some(Vec2::new(b * rw / rh.max(1e-6), b)),
        };
        w.canvas.sprite(id, size, Vec2::new(x, y), &p);
        Ok(())
    })
}

/// Outline segments of every visible 2D body (box edges or an inscribed polygon for circles and capsules), in canvas
/// coordinates, so a shadow light can be blocked by physics colliders.
fn body_occluders(w: &World) -> Vec<[Vec2; 2]> {
    /// Segments around a circle, enough that a shadow reads as round.
    const CIRCLE_SEGMENTS: usize = 12;
    let mut out = Vec::new();
    for (id, object) in w.scene.iter() {
        let Some(body) = object.body2d.as_ref() else { continue };
        if !w.scene.is_visible(id) {
            continue;
        }
        let (position, rotation) = spark_core::physics2d::world_pose(&w.scene, id);
        let turn = Vec2::from_angle(rotation);
        let shapes: Vec<(spark_core::Shape2d, Vec2, f32)> = if body.colliders.is_empty() {
            vec![(body.shape, Vec2::ZERO, 0.0)]
        } else {
            body.colliders.iter().map(|c| (c.shape, c.position, c.rotation)).collect()
        };
        for (shape, offset, angle) in shapes {
            let at = |local: Vec2| position + turn.rotate(offset + Vec2::from_angle(angle).rotate(local));
            match shape {
                spark_core::Shape2d::Box { size } => {
                    let half = size * 0.5;
                    let corners = [at(-half), at(Vec2::new(half.x, -half.y)), at(half), at(Vec2::new(-half.x, half.y))];
                    for i in 0..4 {
                        out.push([corners[i], corners[(i + 1) % 4]]);
                    }
                }
                spark_core::Shape2d::Circle { radius } => {
                    let corners: Vec<Vec2> = (0..CIRCLE_SEGMENTS)
                        .map(|i| at(Vec2::from_angle(i as f32 / CIRCLE_SEGMENTS as f32 * std::f32::consts::TAU) * radius))
                        .collect();
                    for i in 0..CIRCLE_SEGMENTS {
                        out.push([corners[i], corners[(i + 1) % CIRCLE_SEGMENTS]]);
                    }
                }
                spark_core::Shape2d::Capsule { radius, height } => {
                    // The outline of the enclosing box: a capsule casts nearly the same shadow as its box.
                    let half = Vec2::new(radius, height * 0.5);
                    let corners = [at(-half), at(Vec2::new(half.x, -half.y)), at(half), at(Vec2::new(-half.x, half.y))];
                    for i in 0..4 {
                        out.push([corners[i], corners[(i + 1) % 4]]);
                    }
                }
            }
        }
    }
    out
}

fn install_screen(lua: &Lua, g: &Table) -> LuaResult<()> {
    let screen = lua.create_table()?;
    screen.set(
        "mouse",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                let p = w.canvas.to_virtual(w.input.mouse_position);
                Ok((p.x, p.y))
            })
        })?,
    )?;
    screen.set(
        "center",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                let s = w.canvas.size() * 0.5;
                Ok((s.x, s.y))
            })
        })?,
    )?;
    let meta = lua.create_table()?;
    meta.set(
        "__index",
        lua.create_function(|lua, (_, k): (Table, String)| {
            with(lua, |w| {
                let c = &w.canvas;
                Ok(match k.as_str() {
                    "width" => Value::Number(c.size().x as f64),
                    "height" => Value::Number(c.size().y as f64),
                    "scale" => Value::Number(c.scale() as f64),
                    "ambient" => Value::UserData(lua.create_userdata(LuaColor(c.ambient()))?),
                    "pixel_width" => Value::Number(c.output_size().0 as f64),
                    "pixel_height" => Value::Number(c.output_size().1 as f64),
                    _ => {
                        return Err(rt(format!(
                            "screen.{k} does not exist (use screen.width, screen.height, screen.scale, screen.ambient, screen.pixel_width, screen.pixel_height, screen.mouse(), screen.center())"
                        )));
                    }
                })
            })
        })?,
    )?;
    meta.set(
        "__newindex",
        lua.create_function(|lua, (_, k, v): (Table, String, Value)| match k.as_str() {
            "height" => {
                let h = to_num(&v, "screen.height")?;
                if h <= 0.0 {
                    return Err(rt("screen.height must be > 0 (virtual pixels, default 720)"));
                }
                with(lua, |w| {
                    w.canvas.virtual_height = h;
                    Ok(())
                })
            }
            "width" => Err(rt("screen.width can't be set: it follows the window aspect ratio (set screen.height instead)")),
            "ambient" => {
                let c = to_color(&v, "screen.ambient")?;
                with(lua, |w| {
                    w.canvas.set_ambient(c);
                    Ok(())
                })
            }
            _ => Err(rt(format!("screen.{k} can't be set (only screen.height and screen.ambient)"))),
        })?,
    )?;
    screen.set_metatable(Some(meta))?;
    g.set("screen", screen)?;
    Ok(())
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let draw = lua.create_table()?;
    draw.set(
        "rect",
        lua.create_function(|lua, (Num(x), Num(y), Num(ww), Num(h), color, opts): (Num, Num, Num, Num, Value, Option<Table>)| {
            let c = color_or_white(&color, "draw.rect color")?;
            let (align, line) = shape_opts(&opts, "draw.rect", Align::TOP_LEFT)?;
            with(lua, |w| {
                let (pos, size) = (Vec2::new(x, y), Vec2::new(ww, h));
                match line {
                    Some(t) => w.canvas.rect_line(pos, size, t, c, align),
                    None => w.canvas.rect(pos, size, c, align),
                }
                Ok(())
            })
        })?,
    )?;
    draw.set(
        "circle",
        lua.create_function(|lua, (Num(x), Num(y), Num(r), color, opts): (Num, Num, Num, Value, Option<Table>)| {
            let c = color_or_white(&color, "draw.circle color")?;
            let (_, line) = shape_opts(&opts, "draw.circle", Align::CENTER)?;
            with(lua, |w| {
                match line {
                    Some(t) => w.canvas.circle_line(Vec2::new(x, y), r, t, c),
                    None => w.canvas.circle(Vec2::new(x, y), r, c),
                }
                Ok(())
            })
        })?,
    )?;
    draw.set(
        "line",
        lua.create_function(|lua, (Num(x1), Num(y1), Num(x2), Num(y2), color, ONum(width)): (Num, Num, Num, Num, Value, ONum)| {
            let c = color_or_white(&color, "draw.line color")?;
            with(lua, |w| {
                w.canvas.line(Vec2::new(x1, y1), Vec2::new(x2, y2), width.unwrap_or(2.0), c);
                Ok(())
            })
        })?,
    )?;
    draw.set(
        "polygon",
        lua.create_function(|lua, (points, color, opts): (Table, Value, Option<Table>)| {
            let what = "draw.polygon";
            let c = color_or_white(&color, "draw.polygon color")?;
            let (_, line) = shape_opts(&opts, what, Align::TOP_LEFT)?;
            // Accepts {x1, y1, x2, y2, ...} or {{x, y}, {x, y}, ...}.
            let values: Vec<Value> = points.sequence_values::<Value>().collect::<LuaResult<_>>()?;
            let pts: Vec<Vec2> = if values.first().is_some_and(|v| matches!(v, Value::Number(_) | Value::Integer(_))) {
                if !values.len().is_multiple_of(2) {
                    return Err(rt(format!("{what}: flat point list needs an even count (x1, y1, x2, y2, ...)")));
                }
                values.chunks(2).map(|p| Ok(Vec2::new(to_num(&p[0], what)?, to_num(&p[1], what)?))).collect::<LuaResult<_>>()?
            } else {
                values.iter().map(|v| to_vec2(v, what)).collect::<LuaResult<_>>()?
            };
            if pts.len() < 3 {
                return Err(rt(format!("{what}: needs at least 3 points, got {}", pts.len())));
            }
            with(lua, |w| {
                match line {
                    Some(t) => w.canvas.polygon_line(&pts, t, c),
                    None => w.canvas.polygon(&pts, c),
                }
                Ok(())
            })
        })?,
    )?;
    draw.set("sprite", lua.create_function(sprite)?)?;
    draw.set(
        "sprites",
        lua.create_function(|lua, entries: Table| {
            let len = entries.raw_len();
            let mut count = 0;
            for entry in entries.clone().pairs::<Value, Value>() {
                let (key, _) = entry?;
                if !matches!(key, Value::Integer(index) if index > 0 && index as usize <= len) {
                    return Err(rt("draw.sprites: expected a consecutive list"));
                }
                count += 1;
            }
            if count != len {
                return Err(rt("draw.sprites: expected a consecutive list"));
            }
            let mut sprites = Vec::new();
            for entry in entries.sequence_values::<Table>() {
                let entry = entry?;
                for pair in entry.pairs::<String, Value>() {
                    let (key, _) = pair?;
                    if !matches!(key.as_str(), "texture" | "x" | "y" | "depth" | "opts") {
                        return Err(rt(format!("draw.sprites: unknown field '{key}' (allowed: texture, x, y, depth, opts)")));
                    }
                }
                let depth = match entry.get::<Value>("depth")? {
                    Value::Nil => 0.0,
                    value => to_num(&value, "draw.sprites depth")?,
                };
                sprites.push((depth, entry));
            }
            sprites.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (_, entry) in sprites {
                sprite(lua, (entry.get("texture")?, entry.get("x")?, entry.get("y")?, entry.get("opts")?))?;
            }
            Ok(())
        })?,
    )?;
    draw.set(
        "text",
        lua.create_function(|lua, (text, Num(x), Num(y), opts): (Value, Num, Num, Option<Table>)| {
            let text = to_text(&text, "draw.text")?;
            let (p, shadow) = text_params(&opts, "draw.text")?;
            with(lua, |w| {
                let s = w.canvas.text_with_shadow(&text, Vec2::new(x, y), &p, shadow);
                Ok((s.x, s.y))
            })
        })?,
    )?;
    draw.set(
        "measure",
        lua.create_function(|lua, (text, opts): (Value, Option<Table>)| {
            let text = to_text(&text, "draw.measure")?;
            let (p, _) = text_params(&opts, "draw.measure")?;
            with(lua, |w| {
                let s = w.canvas.measure_text(&text, &p);
                Ok((s.x, s.y))
            })
        })?,
    )?;
    draw.set(
        "spark_badge",
        lua.create_function(|lua, opts: Option<Table>| {
            let what = "draw.spark_badge";
            let mut p = spark_core::BadgeParams::default();
            let (mut x, mut y) = (None, None);
            each_opt(
                &opts,
                &mut |k, v| {
                    let wk = format!("{what} option '{k}'");
                    match k {
                        "x" => x = Some(to_num(v, &wk)?),
                        "y" => y = Some(to_num(v, &wk)?),
                        "align" => p.align = to_align(v, &wk)?,
                        "width" => p.width = to_num(v, &wk)?,
                        "margin" => p.margin = to_num(v, &wk)?,
                        "alpha" => p.alpha = to_num(v, &wk)?,
                        _ => return Ok(false),
                    }
                    Ok(true)
                },
                what,
                "x, y, align, width, margin, alpha",
            )?;
            with(lua, |w| {
                if x.is_some() || y.is_some() {
                    let s = w.canvas.size();
                    p.pos = Some(Vec2::new(x.unwrap_or(s.x * p.align.x), y.unwrap_or(s.y * p.align.y)));
                }
                let st = spark_core::branding::badge(w, &p);
                Ok((st.hovered, st.clicked))
            })
        })?,
    )?;
    draw.set(
        "light2d",
        lua.create_function(|lua, opts: Option<Table>| {
            let what = "draw.light2d";
            with(lua, |w| {
                let mut light = Light2d { layer: w.canvas.layer(), ..Light2d::default() };
                let mut layer = None;
                each_opt(
                    &opts,
                    &mut |k, v| {
                        let wk = format!("{what} option '{k}'");
                        match k {
                            "x" => light.position.x = to_num(v, &wk)?,
                            "y" => light.position.y = to_num(v, &wk)?,
                            "color" => light.color = to_color(v, &wk)?,
                            "energy" => light.energy = non_negative(to_num(v, &wk)?, &wk)?,
                            "radius" => light.radius = positive(to_num(v, &wk)?, &wk)?,
                            "falloff" => light.falloff = positive(to_num(v, &wk)?, &wk)?,
                            "shadows" => light.shadows = to_bool(v, &wk)?,
                            "soft" => light.soft = non_negative(to_num(v, &wk)?, &wk)?,
                            "layer" => layer = Some(to_str(v, &wk)?),
                            _ => return Ok(false),
                        }
                        Ok(true)
                    },
                    what,
                    "x, y, color, energy, radius, falloff, shadows, soft, layer",
                )?;
                if let Some(name) = layer {
                    light.layer =
                        Layer::parse(&name).ok_or_else(|| rt(format!("{what}: unknown layer '{name}' (use \"ui\" or \"scene\")")))?;
                }
                if light.shadows && !w.canvas.has_occluders() {
                    // Colliders of the 2D physics step block this light: it is added after the bodies were placed.
                    let segments = body_occluders(w);
                    w.canvas.add_occluders(&segments);
                }
                w.canvas.add_light(light);
                Ok(())
            })
        })?,
    )?;
    draw.set(
        "push",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                w.canvas.push();
                Ok(())
            })
        })?,
    )?;
    draw.set(
        "pop",
        lua.create_function(|lua, ()| {
            with(lua, |w| if w.canvas.pop() { Ok(()) } else { Err(rt("draw.pop() without a matching draw.push()")) })
        })?,
    )?;
    draw.set(
        "translate",
        lua.create_function(|lua, (Num(x), Num(y)): (Num, Num)| {
            with(lua, |w| {
                w.canvas.translate(Vec2::new(x, y));
                Ok(())
            })
        })?,
    )?;
    draw.set(
        "rotate",
        lua.create_function(|lua, Num(a): Num| {
            with(lua, |w| {
                w.canvas.rotate(a);
                Ok(())
            })
        })?,
    )?;
    draw.set(
        "scale",
        lua.create_function(|lua, (Num(sx), ONum(sy)): (Num, ONum)| {
            with(lua, |w| {
                w.canvas.scale_by(Vec2::new(sx, sy.unwrap_or(sx)));
                Ok(())
            })
        })?,
    )?;
    draw.set(
        "layer",
        lua.create_function(|lua, name: Option<String>| {
            with(lua, |w| {
                let old = w.canvas.layer().name();
                if let Some(n) = name {
                    let l = Layer::parse(&n).ok_or_else(|| rt(format!("draw.layer: unknown layer '{n}' (use \"ui\" or \"scene\")")))?;
                    w.canvas.set_layer(l);
                }
                Ok(old)
            })
        })?,
    )?;
    draw.set(
        "filter",
        lua.create_function(|lua, v: Value| {
            let f = to_filter(&v, "draw.filter")?;
            with(lua, |w| {
                w.canvas.nearest = f == spark_core::TextureFilter::Nearest;
                Ok(())
            })
        })?,
    )?;
    draw.set(
        "stats",
        lua.create_function(|lua, ()| {
            let t = lua.create_table()?;
            with(lua, |w| {
                for (name, layer) in [("ui", Layer::Ui), ("scene", Layer::Scene)] {
                    let d = w.canvas.layer_data(layer);
                    t.set(format!("{name}_triangles"), d.vertices.len() / 3)?;
                    t.set(format!("{name}_batches"), d.batches.len())?;
                }
                Ok(())
            })?;
            Ok(t)
        })?,
    )?;
    g.set("draw", draw)?;

    let font = lua.create_table()?;
    font.set(
        "load",
        lua.create_function(|lua, path: String| {
            with(lua, |w| {
                let full = w.assets.resolve(&path).map_err(|e| rt(format!("Font.load: {e}")))?;
                // Reading and parsing a font file is file work, not script time (the watchdog).
                crate::untimed(|| w.canvas.fonts.load(&full)).map(LuaFont).map_err(rt)
            })
        })?,
    )?;
    font.set(
        "fallbacks",
        lua.create_function(|lua, fonts: mlua::Variadic<mlua::UserDataRef<LuaFont>>| {
            let list = fonts.iter().map(|f| f.0).collect();
            with(lua, |w| {
                w.canvas.fonts.set_fallbacks(list);
                Ok(())
            })
        })?,
    )?;
    g.set("Font", font)?;
    install_screen(lua, g)
}

//! `label("text", {...})`: text standing in the scene (see `spark_core::label`).

use mlua::{Lua, Table, Value};
use spark_core::label::{self, LabelStyle};

use crate::convert::*;
use crate::draw::{LuaFont, to_text};
use crate::types::{Obj, apply_props};

pub(crate) const KEYS: &str = "size, color, font, width, align, line_height, outline, outline_color, pixels";

/// `false` = not a key of the style.
fn set(style: &mut LabelStyle, key: &str, v: &Value, what: &str) -> LuaResult<bool> {
    match key {
        "size" => style.size = positive(to_num(v, what)?, what)?,
        "color" => style.color = to_color(v, what)?,
        "font" => {
            style.font = match v {
                Value::Nil => spark_core::FontId::DEFAULT,
                Value::UserData(ud) => ud.borrow::<LuaFont>().map_err(|_| rt(format!("{what}: expected a font from Font.load(...)")))?.0,
                _ => return Err(rt(format!("{what}: expected a font from Font.load(...), got {}", v.type_name()))),
            }
        }
        "width" => style.width = if v.is_nil() { None } else { Some(positive(to_num(v, what)?, what)?) },
        "align" => {
            style.align = match to_str(v, what)?.as_str() {
                "left" => 0.0,
                "center" => 0.5,
                "right" => 1.0,
                other => return Err(rt(format!("{what}: unknown '{other}' (use \"left\", \"center\" or \"right\")"))),
            }
        }
        "line_height" => style.line_height = positive(to_num(v, what)?, what)?,
        "outline" => style.rim = in_range(to_num(v, what)?, 0.0, 0.25, what, " of the line height")?,
        "outline_color" => style.rim_color = to_color(v, what)?,
        "pixels" => style.pixels = in_range(to_num(v, what)?, 8.0, 256.0, what, " pixels per line")? as u16,
        _ => return Ok(false),
    }
    Ok(true)
}

/// `obj:set_label({...})`.
pub(crate) fn restyle(lua: &Lua, obj: Obj, opts: Table) -> LuaResult<()> {
    let found = with(lua, |w| Ok(w.labels.get(obj.0).map(|(text, style)| (text.to_string(), style))))?;
    let (mut text, mut style) = found.ok_or_else(|| rt("obj:set_label: this object is not a label (make one with label(\"text\"))"))?;
    for pair in opts.pairs::<String, Value>() {
        let (key, v) = pair?;
        let what = format!("set_label: '{key}'");
        if key == "text" {
            text = to_text(&v, &what)?;
        } else if !set(&mut style, &key, &v, &what)? {
            return Err(rt(format!("set_label: unknown option '{key}' (allowed: text, {KEYS})")));
        }
    }
    with(lua, |w| Ok(label::set(w, obj.0, &text, style))).map(|_| ())
}

/// `obj.text = v`.
pub(crate) fn set_text(lua: &Lua, obj: Obj, v: &Value) -> LuaResult<()> {
    let text = to_text(v, "obj.text")?;
    let done = with(lua, |w| {
        let Some(style) = w.labels.get(obj.0).map(|(_, s)| s) else { return Ok(false) };
        Ok(label::set(w, obj.0, &text, style))
    })?;
    if done { Ok(()) } else { Err(rt("obj.text: this object is not a label (make one with label(\"text\"))")) }
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set(
        "label",
        lua.create_function(|lua, (text, opts): (Value, Option<Table>)| {
            let text = to_text(&text, "label")?;
            let mut style = LabelStyle::default();
            let props = lua.create_table()?;
            for pair in opts.iter().flat_map(|o| o.pairs::<String, Value>()) {
                let (key, v) = pair?;
                if !set(&mut style, &key, &v, &format!("label: '{key}'"))? {
                    props.set(key, v)?;
                }
            }
            with(lua, |w| {
                let id = label::spawn(w, &text, style);
                if let Err(e) = apply_props(w, id, Some(props)) {
                    w.destroy_object(id);
                    return Err(e);
                }
                Ok(Obj(id))
            })
        })?,
    )
}

//! Object layers are authored data, separate from the drawable/collidable tile index.
//! Return fresh ordinary tables so edits to a script's copy never mutate the map.

use super::{Json, LayerMeta, Tiles, number};
use crate::convert::*;
use mlua::{Lua, Table, Value};
use spark_core::Vec2;
use spark_core::tilegrid::TileGrid;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ObjectLayer {
    pub(super) name: String,
    items: Vec<MapObject>,
}

#[derive(Clone, Debug, PartialEq)]
struct MapObject {
    id: Option<u32>,
    name: String,
    class: String,
    position: Vec2,
    size: Vec2,
    /// Corners of a rectangle, clockwise from its first one: a diamond on an isometric map.
    corners: Vec<Vec2>,
    visible: bool,
    properties: Vec<(String, Json)>,
}

impl MapObject {
    // Older versions ignored all objects. Unsupported entries must neither break
    // old levels nor silently turn their bounding boxes into gameplay triggers.
    fn read(value: &Json, meta: LayerMeta, grid: &TileGrid) -> Option<Self> {
        let flag = |key: &str, default| value.get(key).map_or(Some(default), Json::as_bool);
        if ["gid", "polygon", "polyline", "text", "template", "shape"].iter().any(|&k| value.get(k).is_some())
            || flag("ellipse", false)?
            || value.get("rotation").map_or(Some(0.0), Json::as_f64)? != 0.0
        {
            return None;
        }
        let point = flag("point", false)?;
        let at = Vec2::new(value.get("x")?.as_f64()? as f32, value.get("y")?.as_f64()? as f32);
        let size = Vec2::new(number(value, "width", 0.0).ok()?, number(value, "height", 0.0).ok()?);
        // The offset of a layer is in pixels of the picture, the place of an object along the axes of the tiles.
        let place = |p: Vec2| meta.offset + grid.project(at + p);
        let corners = if point { Vec::new() } else { [Vec2::ZERO, size.with_y(0.0), size, size.with_x(0.0)].map(place).to_vec() };
        let position = corners.iter().copied().reduce(Vec2::min).unwrap_or_else(|| place(Vec2::ZERO));
        let end = corners.iter().copied().reduce(Vec2::max).unwrap_or(position);
        if !position.is_finite() || !end.is_finite() || (point && size != Vec2::ZERO) || (!point && size.min_element() <= 0.0) {
            return None;
        }
        let name = |key: &str| value.get(key).and_then(Json::as_str).unwrap_or_default();
        let class = if name("class").is_empty() { name("type") } else { name("class") };
        let properties = value
            .get("properties")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p.get("name")?.as_str()?.to_owned(), p.get("value")?.clone())))
            .collect();
        Some(Self {
            id: value.get("id").and_then(Json::as_u64).and_then(|id| u32::try_from(id).ok()).filter(|&id| id > 0),
            name: name("name").to_owned(),
            class: class.to_owned(),
            position,
            size: if corners.is_empty() || grid.project(size) == size { size } else { end - position },
            corners,
            visible: meta.visible && meta.opacity > 0.0 && meta.tint.a > 0.0 && flag("visible", true)?,
            properties,
        })
    }
}

impl ObjectLayer {
    pub(super) fn read(layer: &Json, name: String, meta: LayerMeta, grid: &TileGrid) -> Self {
        let items =
            layer.get("objects").and_then(Json::as_array).into_iter().flatten().filter_map(|v| MapObject::read(v, meta, grid)).collect();
        Self { name, items }
    }

    pub(super) fn resolve<'a>(map: &'a Tiles, layer: &Value, what: &str) -> LuaResult<&'a Self> {
        let name = to_str(layer, &format!("{what}: object layer"))?;
        let mut matches = map.object_layers.iter().filter(|l| l.name == name);
        let found =
            matches.next().ok_or_else(|| rt(format!("{what}: no object layer '{name}'; see map.object_layers for group/layer paths")))?;
        if matches.next().is_some() {
            return Err(rt(format!("{what}: ambiguous object layer '{name}'; give each object layer a unique group/layer path in Tiled")));
        }
        Ok(found)
    }

    pub(super) fn list(&self, lua: &Lua, opts: Option<Table>) -> LuaResult<Table> {
        let mut query = Query::new(lua, "tilemap:objects", opts)?;
        let out = lua.create_table_with_capacity(self.items.len().min(QUERY_LIMIT), 0)?;
        for (i, item) in self.items.iter().enumerate() {
            out.raw_set(i + 1, query.snapshot(&self.name, item)?)?;
        }
        Ok(out)
    }

    pub(super) fn find(&self, lua: &Lua, key: &Value, opts: Option<Table>) -> LuaResult<Option<Table>> {
        let mut query = Query::new(lua, "tilemap:object", opts)?;
        let bad = "tilemap:object: expected a name or a positive integer Tiled ID";
        let (name, id) = match key {
            Value::String(s) => (Some(s.to_str()?.to_owned()), None),
            Value::Number(_) | Value::Integer(_) => {
                let id = to_num64(key, "tilemap:object: id")?;
                if id.fract() != 0.0 || !(1.0..=f64::from(u32::MAX)).contains(&id) {
                    return Err(rt(bad));
                }
                (None, Some(id as u32))
            }
            _ => return Err(rt(bad)),
        };
        let mut matches = self.items.iter().filter(|o| match &name {
            Some(name) => &o.name == name,
            None => o.id == id,
        });
        let Some(found) = matches.next() else { return Ok(None) };
        if matches.next().is_some() {
            return Err(rt(format!("tilemap:object: ambiguous object in '{}'; use map:objects or a unique Tiled ID", self.name)));
        }
        query.snapshot(&self.name, found).map(Some)
    }
}

// Bound conversion work per request, not at map load: a large unrelated object
// layer must not prevent scripts from loading the terrain or querying one spawn.
const QUERY_LIMIT: usize = 65_536;
const PROPERTY_DEPTH: usize = 16;

struct Query<'a> {
    lua: &'a Lua,
    what: &'static str,
    place: Placement,
    remaining: usize,
}

/// Where the map is drawn: `{ origin = {x, y}, scale = 1 }`, as given to `draw.tilemap`.
#[derive(Clone, Copy)]
pub(super) struct Placement {
    origin: Vec2,
    scale: f32,
}

impl Placement {
    pub(super) fn apply(self, p: Vec2) -> Vec2 {
        self.origin + p * self.scale
    }

    pub(super) fn read(what: &str, opts: Option<Table>) -> LuaResult<Self> {
        let mut query = Self { origin: Vec2::ZERO, scale: 1.0 };
        if let Some(opts) = opts {
            check_table_keys(&opts, what, &["origin", "scale"])?;
            if let Some(value) = opts.raw_get::<Option<Value>>("origin")? {
                let at = format!("{what}: origin");
                query.origin = if let Value::Table(t) = &value {
                    // A misspelt or incomplete origin must not silently place a player at zero.
                    let (x, y) = if t.raw_len() == 0 {
                        check_table_keys(t, &at, &["x", "y"])?;
                        (t.raw_get("x")?, t.raw_get("y")?)
                    } else {
                        if t.raw_len() != 2 || t.pairs::<Value, Value>().take(3).count() != 2 {
                            return Err(rt(format!("{at}: use {{x, y}} or {{x = ..., y = ...}}")));
                        }
                        (t.raw_get(1)?, t.raw_get(2)?)
                    };
                    Vec2::new(to_num(&x, &format!("{at}.x"))?, to_num(&y, &format!("{at}.y"))?)
                } else {
                    to_vec2(&value, &at)?
                };
            }
            if let Some(value) = opts.raw_get::<Option<Value>>("scale")? {
                let at = format!("{what}: scale");
                query.scale = positive(to_num(&value, &at)?, &at)?;
            }
        }
        Ok(query)
    }
}

impl<'a> Query<'a> {
    fn new(lua: &'a Lua, what: &'static str, opts: Option<Table>) -> LuaResult<Self> {
        Ok(Self { lua, what, place: Placement::read(what, opts)?, remaining: QUERY_LIMIT })
    }

    fn charge(&mut self) -> LuaResult<()> {
        self.remaining = self.remaining.checked_sub(1).ok_or_else(|| {
            rt(format!("{}: over {QUERY_LIMIT} objects and property values; query a smaller layer or a single object", self.what))
        })?;
        Ok(())
    }

    fn snapshot(&mut self, layer: &str, item: &MapObject) -> LuaResult<Table> {
        self.charge()?;
        let point = item.size == Vec2::ZERO;
        let pos = self.place.apply(item.position);
        let size = item.size * self.place.scale;
        let end = pos + size;
        if !pos.is_finite() || !end.is_finite() || (!point && !end.cmpgt(pos).all()) {
            return Err(rt(format!("{}: '{}' in '{layer}' cannot be represented at this origin and scale", self.what, item.name)));
        }
        let out = self.lua.create_table_with_capacity(0, 12)?;
        out.raw_set("id", item.id)?;
        out.raw_set("layer", layer)?;
        out.raw_set("name", item.name.as_str())?;
        out.raw_set("type", item.class.as_str())?;
        out.raw_set("shape", if point { "point" } else { "rectangle" })?;
        out.raw_set("x", pos.x)?;
        out.raw_set("y", pos.y)?;
        out.raw_set("width", size.x)?;
        out.raw_set("height", size.y)?;
        if !point {
            let corners = item.corners.iter().flat_map(|&p| self.place.apply(p).to_array());
            out.raw_set("points", self.lua.create_sequence_from(corners)?)?;
        }
        out.raw_set("visible", item.visible)?;
        let properties = self.lua.create_table()?;
        for (name, value) in &item.properties {
            properties.raw_set(name.as_str(), self.property(value, PROPERTY_DEPTH)?)?;
        }
        out.raw_set("properties", properties)?;
        Ok(out)
    }

    // Plain JSON only. A file is a string, an object reference is a number,
    // and even keys such as "$vec" or "$pairs" have no save-codec meaning here.
    fn property(&mut self, value: &Json, depth: usize) -> LuaResult<Value> {
        self.charge()?;
        let table = match value {
            Json::Null => return Ok(Value::Nil),
            Json::Bool(v) => return Ok(Value::Boolean(*v)),
            Json::Number(v) => return Ok(Value::Number(v.as_f64().ok_or_else(|| rt("invalid Tiled property number"))?)),
            Json::String(v) => return Ok(Value::String(self.lua.create_string(v)?)),
            Json::Array(_) | Json::Object(_) => self.lua.create_table()?,
        };
        let next = depth.checked_sub(1).ok_or_else(|| rt(format!("{}: property nesting exceeds {PROPERTY_DEPTH} levels", self.what)))?;
        if let Some(values) = value.as_array() {
            for (i, child) in values.iter().enumerate() {
                table.raw_set(i + 1, self.property(child, next)?)?;
            }
        } else if let Some(values) = value.as_object() {
            for (key, child) in values {
                table.raw_set(key.as_str(), self.property(child, next)?)?;
            }
        }
        Ok(Value::Table(table))
    }
}

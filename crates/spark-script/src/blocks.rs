//! Luau: `obj:blocks()`, a level built from pieces on a grid, and the turns of its pieces (`Blocks`).

use mlua::{Lua, MetaMethod, MultiValue, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::blocks::{Block, Blocks, Cell, build, turns};
use spark_core::{ObjectId, Vec3, World};
use spark_reflect::Reflect;

use crate::convert::*;
use crate::types::Obj;

/// Cells one call may list.
const MAX_LISTED: usize = 2_000_000;

#[derive(Clone, Copy)]
struct LuaBlocks(ObjectId);

fn read<R>(lua: &Lua, id: ObjectId, f: impl FnOnce(&World, &Blocks) -> LuaResult<R>) -> LuaResult<R> {
    with(lua, |w| {
        let blocks = w.scene.get(id).ok_or_else(dead)?.blocks.as_ref().ok_or_else(none)?;
        f(w, blocks)
    })
}

fn edit<R>(lua: &Lua, id: ObjectId, f: impl FnOnce(&mut Blocks) -> LuaResult<R>) -> LuaResult<R> {
    with(lua, |w| f(w.scene.get_mut(id).ok_or_else(dead)?.blocks.as_mut().ok_or_else(none)?))
}

fn none() -> mlua::Error {
    rt("blocks: the object has none (obj:blocks({ palette = ... }) adds them)")
}

fn to_cell(v: &Value, what: &str) -> LuaResult<Cell> {
    let v = to_vec3(v, what)?;
    let whole = v.round();
    if (v - whole).abs().max_element() > 1e-3 || whole.abs().max_element() > 1e6 {
        return Err(rt(format!("{what}: a cell has whole numbers, got {}, {}, {} (cell_at gives the cell of a point)", v.x, v.y, v.z)));
    }
    Ok(whole.as_ivec3())
}

fn from_cell(c: Cell) -> mlua::Vector {
    vv(c.as_vec3())
}

fn to_turn(v: Option<f32>, what: &str) -> LuaResult<u8> {
    match v {
        None => Ok(0),
        Some(n) if n.fract() == 0.0 && (0.0..f32::from(turns::COUNT)).contains(&n) => Ok(n as u8),
        Some(n) => Err(rt(format!("{what}: a turn is a whole number from 0 to {}, got {n}", turns::COUNT - 1))),
    }
}

/// `nil` and `false` empty a cell.
fn to_block(blocks: &mut Blocks, piece: &Value, turn: u8, what: &str) -> LuaResult<Option<Block>> {
    match piece {
        Value::Nil | Value::Boolean(false) => Ok(None),
        Value::String(name) => {
            let piece = blocks.cells.piece(&name.to_str()?).map_err(|e| rt(format!("{what}: {e}")))?;
            Ok(Some(Block { piece, turn }))
        }
        other => Err(rt(format!("{what}: expected the name of a piece or nil, got {}", other.type_name()))),
    }
}

/// A piece the palette does not have is a typo; without a readable palette nobody can tell.
fn known(lua: &Lua, id: ObjectId, piece: &Value, what: &str) -> LuaResult<()> {
    let Value::String(name) = piece else { return Ok(()) };
    let name = name.to_str()?;
    with(lua, |w| {
        let path = w.scene.get(id).ok_or_else(dead)?.blocks.as_ref().ok_or_else(none)?.palette.clone();
        let Ok(palette) = build::palette_of(w, &path) else { return Ok(()) };
        if palette.get(&name).is_some() {
            return Ok(());
        }
        Err(rt(format!("{what}: '{path}' has no piece '{}'{}", &*name, crate::names::suggestion(&name, palette.names()))))
    })
}

fn listed(lua: &Lua, blocks: &Blocks, cell: Cell, b: Block) -> LuaResult<Table> {
    let t = lua.create_table_with_capacity(0, 3)?;
    t.raw_set("cell", from_cell(cell))?;
    t.raw_set("piece", blocks.cells.name(b.piece))?;
    t.raw_set("turn", b.turn)?;
    Ok(t)
}

fn raycast(lua: &Lua, id: ObjectId, (origin, dir, max, opts): (Value, Value, Option<Num>, Option<Table>)) -> LuaResult<Value> {
    let what = "blocks:raycast";
    let origin = to_vec3(&origin, what)?;
    let dir = to_vec3(&dir, what)?.normalize_or_zero();
    let max = max.map_or(Ok(1000.0), |Num(m)| positive(m, what))?;
    let (mut floor, mut whole) = (None, false);
    if let Some(t) = &opts {
        check_table_keys(t, what, &["floor", "whole"])?;
        floor = t.get::<Option<Num>>("floor")?.map(|n| n.0);
        whole = t.get::<Option<bool>>("whole")?.unwrap_or(false);
    }
    if dir == Vec3::ZERO {
        return Err(rt(format!("{what}: the direction has no length")));
    }
    let found = with(lua, |w| {
        build::sync(w);
        let blocks = w.scene.get(id).ok_or_else(dead)?.blocks.as_ref().ok_or_else(none)?;
        if let Some(hit) = build::raycast(w, id, origin, dir, max, whole) {
            let name = blocks.cells.name(hit.block.piece).to_string();
            return Ok(Some((Some((hit.cell, name, hit.block.turn)), hit.cell + hit.face, hit.face, hit.point, hit.normal, hit.distance)));
        }
        // Nothing stands there yet: the plane below a layer of cells.
        let Some(level) = floor else { return Ok(None) };
        let place = w.scene.world_matrix(id);
        let inverse = place.inverse();
        let (o, d) = (inverse.transform_point3(origin), inverse.transform_vector3(dir));
        let t = (level.floor() * blocks.size().y - o.y) / d.y;
        if !t.is_finite() || t < 0.0 || t > max {
            return Ok(None);
        }
        let mut cell = blocks.cell_at(o + d * t);
        cell.y = level.floor() as i32;
        let up = place.inverse().transpose().transform_vector3(Vec3::Y).normalize_or(Vec3::Y);
        Ok(Some((None, cell, Cell::Y, origin + dir * t, up, t)))
    })?;
    let Some((hit, place, face, point, normal, distance)) = found else { return Ok(Value::Nil) };
    let t = lua.create_table()?;
    if let Some((cell, piece, turn)) = hit {
        t.raw_set("cell", from_cell(cell))?;
        t.raw_set("piece", piece)?;
        t.raw_set("turn", turn)?;
    }
    t.raw_set("place", from_cell(place))?;
    t.raw_set("face", from_cell(face))?;
    t.raw_set("point", vv(point))?;
    t.raw_set("normal", vv(normal))?;
    t.raw_set("distance", distance)?;
    Ok(Value::Table(t))
}

impl UserData for LuaBlocks {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("palette", |lua, this| read(lua, this.0, |_, b| Ok(b.palette.clone())));
        f.add_field_method_set("palette", |lua, this, v: String| {
            edit(lua, this.0, |b| {
                b.palette = v;
                Ok(())
            })
        });
        f.add_field_method_get("cell", |lua, this| read(lua, this.0, |_, b| Ok(vv(b.size()))));
        f.add_field_method_set("cell", |lua, this, v: Value| {
            let size = to_scale(&v, "blocks.cell")?;
            edit(lua, this.0, |b| b.set("cell", spark_reflect::Value::Vec3(size.to_array())).map_err(|e| rt(format!("blocks: {e}"))))
        });
        f.add_field_method_get("distance", |lua, this| read(lua, this.0, |_, b| Ok(b.distance)));
        f.add_field_method_set("distance", |lua, this, Num(v): Num| {
            let v = in_range(v, 1.0, 100_000.0, "blocks.distance", "m")?;
            edit(lua, this.0, |b| {
                b.distance = v;
                Ok(())
            })
        });
        f.add_field_method_get("shadows", |lua, this| read(lua, this.0, |_, b| Ok(b.shadows)));
        f.add_field_method_set("shadows", |lua, this, v: bool| {
            edit(lua, this.0, |b| {
                b.shadows = v;
                Ok(())
            })
        });
        f.add_field_method_get("count", |lua, this| read(lua, this.0, |_, b| Ok(b.cells.len())));
        f.add_field_method_get("problems", |lua, this| {
            let list = with(lua, |w| {
                build::sync(w);
                Ok(w.blocks.problems(this.0).to_vec())
            })?;
            lua.create_sequence_from(list)
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("get", |lua, this, cell: Value| {
            let cell = to_cell(&cell, "blocks:get")?;
            let found = read(lua, this.0, |_, b| Ok(b.cells.get(cell).map(|k| (b.cells.name(k.piece).to_string(), k.turn))))?;
            Ok(match found {
                Some((name, turn)) => MultiValue::from_vec(vec![Value::String(lua.create_string(name)?), Value::Integer(turn.into())]),
                None => MultiValue::from_vec(vec![Value::Nil]),
            })
        });
        m.add_method("set", |lua, this, (cell, piece, ONum(turn)): (Value, Value, ONum)| {
            let what = "blocks:set";
            let (cell, turn) = (to_cell(&cell, what)?, to_turn(turn, what)?);
            known(lua, this.0, &piece, what)?;
            edit(lua, this.0, |b| {
                let block = to_block(b, &piece, turn, what)?;
                b.cells.set(cell, block).map_err(|e| rt(format!("{what}: {e}")))
            })
        });
        m.add_method("fill", |lua, this, (a, z, piece, ONum(turn)): (Value, Value, Value, ONum)| {
            let what = "blocks:fill";
            let (a, z, turn) = (to_cell(&a, what)?, to_cell(&z, what)?, to_turn(turn, what)?);
            known(lua, this.0, &piece, what)?;
            edit(lua, this.0, |b| {
                let block = to_block(b, &piece, turn, what)?;
                b.cells.fill(a, z, block).map_err(|e| rt(format!("{what}: {e}")))
            })
        });
        m.add_method("set_many", |lua, this, list: Table| {
            let what = "blocks:set_many";
            let mut cells = Vec::with_capacity(list.raw_len());
            let mut names: Vec<Value> = Vec::new();
            for (i, t) in list.sequence_values::<Table>().enumerate() {
                let t = t.map_err(|_| rt(format!("{what}[{}]: expected {{ cell = ..., piece = ..., turn = ... }}", i + 1)))?;
                let what = format!("{what}[{}]", i + 1);
                let piece: Value = t.get("piece")?;
                let ONum(turn) = t.get("turn")?;
                let at = names.iter().position(|n| *n == piece).unwrap_or_else(|| {
                    names.push(piece);
                    names.len() - 1
                });
                cells.push((to_cell(&t.get("cell")?, &what)?, at, to_turn(turn, &what)?));
            }
            for name in &names {
                known(lua, this.0, name, what)?;
            }
            // All of it or nothing: a bad cell in the middle leaves the level alone.
            edit(lua, this.0, |b| {
                let mut next = b.clone();
                let numbers = names.iter().map(|n| to_block(&mut next, n, 0, what)).collect::<LuaResult<Vec<_>>>()?;
                let mut changed = 0;
                for (cell, at, turn) in cells {
                    let block = numbers[at].map(|k| Block { turn, ..k });
                    changed += usize::from(next.cells.set(cell, block).map_err(|e| rt(format!("{what}: {e}")))?);
                }
                *b = next;
                Ok(changed)
            })
        });
        m.add_method("replace", |lua, this, (old, new): (String, Value)| {
            let what = "blocks:replace";
            known(lua, this.0, &new, what)?;
            edit(lua, this.0, |b| {
                let Some(old) = b.cells.names().iter().position(|n| *n == old) else { return Ok(0) };
                let new = to_block(b, &new, 0, what)?.map(|k| k.piece);
                Ok(b.cells.replace(old as u16, new))
            })
        });
        m.add_method("clear", |lua, this, ()| {
            edit(lua, this.0, |b| {
                b.cells.clear();
                Ok(())
            })
        });
        m.add_method("cells", |lua, this, opts: Option<Table>| {
            let what = "blocks:cells";
            let (mut piece, mut min, mut max) = (None, Cell::MIN, Cell::MAX);
            if let Some(t) = &opts {
                check_table_keys(t, what, &["piece", "min", "max"])?;
                piece = t.get::<Option<String>>("piece")?;
                let corner = |key: &str, other: Cell| match t.get::<Value>(key)? {
                    Value::Nil => Ok(other),
                    v => to_cell(&v, &format!("{what}.{key}")),
                };
                (min, max) = (corner("min", min)?, corner("max", max)?);
            }
            let blocks = read(lua, this.0, |_, b| Ok(b.clone()))?;
            let wanted = |(cell, b): &(Cell, Block)| {
                cell.cmpge(min).all() && cell.cmple(max).all() && piece.as_ref().is_none_or(|p| blocks.cells.name(b.piece) == p)
            };
            let out = lua.create_table()?;
            for (i, (cell, b)) in blocks.cells.iter().filter(wanted).enumerate() {
                if i >= MAX_LISTED {
                    return Err(rt(format!("{what}: more than {MAX_LISTED} cells (ask for a part of them with min and max)")));
                }
                out.raw_push(listed(lua, &blocks, cell, b)?)?;
            }
            Ok(out)
        });
        m.add_method("bounds", |lua, this, ()| {
            let found = read(lua, this.0, |_, b| Ok(b.cells.bounds()))?;
            Ok(found.map_or((None, None), |(a, b)| (Some(from_cell(a)), Some(from_cell(b)))))
        });
        m.add_method("cell_at", |lua, this, point: Value| {
            let point = to_vec3(&point, "blocks:cell_at")?;
            read(lua, this.0, |w, b| Ok(from_cell(b.cell_at(w.scene.world_matrix(this.0).inverse().transform_point3(point)))))
        });
        m.add_method("position", |lua, this, cell: Value| {
            let cell = to_vec3(&cell, "blocks:position")?;
            read(lua, this.0, |w, b| Ok(vv(w.scene.world_matrix(this.0).transform_point3((cell + 0.5) * b.size()))))
        });
        m.add_method("raycast", |lua, this, args| raycast(lua, this.0, args));
        m.add_method("pieces", |lua, this, ()| {
            let names = with(lua, |w| {
                let path = w.scene.get(this.0).ok_or_else(dead)?.blocks.as_ref().ok_or_else(none)?.palette.clone();
                let palette = build::palette_of(w, &path).map_err(|e| rt(format!("blocks: {e}")))?;
                Ok(palette.names().map(str::to_string).collect::<Vec<_>>())
            })?;
            lua.create_sequence_from(names)
        });
        m.add_method("to_text", |lua, this, ()| read(lua, this.0, |_, b| Ok(b.cells.encode().join("\n"))));
        m.add_method("from_text", |lua, this, text: String| {
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let cells = spark_core::blocks::BlockGrid::decode(&lines).map_err(|e| rt(format!("blocks:from_text: {e}")))?;
            edit(lua, this.0, |b| {
                b.cells = cells;
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::Eq, |_, this, other: mlua::UserDataRef<LuaBlocks>| Ok(this.0 == other.0));
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| read(lua, this.0, |_, b| Ok(format!("Blocks({} cells)", b.cells.len()))));
    }
}

pub(crate) fn add_object_methods<M: UserDataMethods<Obj>>(m: &mut M) {
    m.add_method("blocks", |lua: &Lua, this, spec: Option<Value>| {
        let given = match &spec {
            Some(Value::String(path)) => Some(spark_reflect::Value::Map(vec![(
                "palette".into(),
                spark_reflect::Value::Str(path.to_string_lossy()),
            )])),
            Some(v @ Value::Table(_)) => Some(crate::object_scripts::lua_to_prop(v, "blocks", 0)?),
            Some(Value::Nil) | None => None,
            Some(_) => return Err(rt("blocks: expected the path of a palette or a table")),
        };
        let made = given.as_ref().map(|v| Blocks::from_value(v).map_err(|e| rt(format!("blocks: {e}")))).transpose()?;
        with(lua, |w| {
            if !w.scene.contains(this.0) {
                return Err(dead());
            }
            if let Some(mut made) = made {
                let palette = build::palette_of(w, &made.palette).map_err(|e| rt(format!("blocks: {e}")))?;
                // The palette knows how large its pieces are.
                if let Some(spark_reflect::Value::Map(fields)) = &given
                    && !fields.iter().any(|(k, _)| k == "cell")
                    && let Some(cell) = palette.cell
                {
                    made.cell = cell;
                }
                w.scene[this.0].blocks = Some(made);
            } else if w.scene[this.0].blocks.is_none() {
                return Err(none());
            }
            Ok(LuaBlocks(this.0))
        })
    });
}

/// `Blocks`: what one can do with the 24 turns of a piece.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set(
        "turned",
        lua.create_function(|_, (Num(turn), axis, ONum(quarters)): (Num, Value, ONum)| {
            let what = "Blocks.turned";
            let axis = match &axis {
                Value::String(s) => match s.to_string_lossy().as_str() {
                    "x" => Cell::X,
                    "y" => Cell::Y,
                    "z" => Cell::Z,
                    other => return Err(rt(format!("{what}: unknown axis '{other}' (x, y or z)"))),
                },
                v => to_cell(v, what)?,
            };
            if !turns::TOPS.contains(&axis) {
                return Err(rt(format!("{what}: expected \"x\", \"y\", \"z\" or a direction along one of them")));
            }
            let quarters = quarters.unwrap_or(1.0);
            if quarters.fract() != 0.0 || quarters.abs() > 1e6 {
                return Err(rt(format!("{what}: quarters must be a whole number")));
            }
            Ok(turns::turned(to_turn(Some(turn), what)?, axis, quarters as i32))
        })?,
    )?;
    t.set("rotation", lua.create_function(|_, Num(turn): Num| Ok(vv(euler(turns::rotation(to_turn(Some(turn), "Blocks.rotation")?)))))?)?;
    t.set(
        "turn_of",
        lua.create_function(|_, rotation: Value| Ok(turns::nearest(from_euler(to_vec3(&rotation, "Blocks.turn_of")?))))?,
    )?;
    g.set("Blocks", t)
}

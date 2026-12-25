//! Questions about the cells of a map: places, neighbours, lines, ranges and paths, on every kind of grid.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use mlua::{Lua, Table, UserDataMethods, Value};
use spark_core::tilegrid::TileCell;

use super::objects::Placement;
use super::{LuaTilemap, TILE_ID_MASK, Tiles, layer_index};
use crate::convert::*;

/// Most cells one question answers with.
const MAX_CELLS: i64 = 1_000_000;
/// Cells a path search may visit when `max_cells` is not given.
const SEARCH_CELLS: usize = 200_000;

/// A one-based cell of a script.
fn cell_of(c: i64, r: i64, what: &str) -> LuaResult<TileCell> {
    // Far enough from the ends of the numbers for any sum of two cells.
    const FAR: i64 = 1 << 40;
    if !(-FAR..=FAR).contains(&c) || !(-FAR..=FAR).contains(&r) {
        return Err(rt(format!("{what}: cell ({c}, {r}) is too far away")));
    }
    Ok((c - 1, r - 1))
}

fn cell_table(lua: &Lua, (c, r): TileCell) -> LuaResult<Table> {
    let t = lua.create_table_with_capacity(0, 3)?;
    t.raw_set("column", c + 1)?;
    t.raw_set("row", r + 1)?;
    Ok(t)
}

fn cell_list(lua: &Lua, cells: impl IntoIterator<Item = TileCell>) -> LuaResult<Table> {
    let out = lua.create_table()?;
    for (i, cell) in cells.into_iter().enumerate() {
        out.raw_set(i + 1, cell_table(lua, cell)?)?;
    }
    Ok(out)
}

fn diagonal(opts: Option<&Table>, what: &str) -> LuaResult<bool> {
    let Some(opts) = opts else { return Ok(false) };
    check_table_keys(opts, what, &["diagonal"])?;
    Ok(opts.raw_get::<Option<bool>>("diagonal")?.unwrap_or(false))
}

/// The rules of `map:path` and `map:reachable`.
struct Walk {
    diagonal: bool,
    blocked: HashSet<u32>,
    solid: bool,
    cost: HashMap<u32, f64>,
    layer: usize,
    max_cells: usize,
    max_cost: f64,
}

impl Walk {
    fn read(t: &Tiles, opts: Option<Table>, what: &str) -> LuaResult<Self> {
        let mut walk = Self {
            diagonal: false,
            blocked: HashSet::new(),
            solid: true,
            cost: HashMap::new(),
            layer: layer_index(t, None, what)?,
            max_cells: SEARCH_CELLS,
            max_cost: f64::INFINITY,
        };
        for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
            let (key, v) = pair?;
            let at = format!("{what}: {key}");
            let list = |v: &Value| match v {
                Value::Table(t) => Ok(t.clone()),
                _ => Err(rt(format!("{at}: expected a table"))),
            };
            match key.as_str() {
                "diagonal" => walk.diagonal = to_bool(&v, &at)?,
                "solid" => walk.solid = to_bool(&v, &at)?,
                "layer" => walk.layer = layer_index(t, Some(to_str(&v, &at)?), what)?,
                "blocked" => walk.blocked = list(&v)?.sequence_values::<u32>().collect::<LuaResult<_>>()?,
                "cost" => {
                    for pair in list(&v)?.pairs::<u32, Value>() {
                        let (id, cost) = pair?;
                        let cost = to_num64(&cost, &at)?;
                        if cost <= 0.0 {
                            return Err(rt(format!("{at}: the cost of tile {id} must be greater than 0 (use blocked for a wall)")));
                        }
                        walk.cost.insert(id, cost);
                    }
                }
                "max_cost" => walk.max_cost = f64::from(non_negative(to_num(&v, &at)?, &at)?),
                "max_cells" => walk.max_cells = (positive(to_num(&v, &at)?, &at)? as usize).clamp(1, MAX_CELLS as usize),
                _ => {
                    return Err(rt(format!(
                        "{what}: unknown option '{key}' (allowed: layer, blocked, solid, cost, diagonal, max_cost, max_cells)"
                    )));
                }
            }
        }
        Ok(walk)
    }

    /// What a step onto a cell costs; `None` where nobody can stand. Infinite maps end where their tiles end.
    fn step(&self, t: &Tiles, cell: TileCell) -> Option<f64> {
        let id = t.get(self.layer, cell.0, cell.1);
        let there = t.inside(cell) && !(id == 0 && matches!(t.sparse.get(self.layer), Some(Some(_))));
        if !there || self.blocked.contains(&id) || (self.solid && t.is_solid(cell.0, cell.1)) {
            return None;
        }
        Some(self.cost.get(&id).copied().unwrap_or(1.0))
    }

    /// The cells one step away. A diagonal step does not cut the corner of a wall.
    fn around(&self, t: &Tiles, cell: TileCell, out: &mut Vec<(TileCell, f64)>) {
        out.clear();
        let sides = t.grid.neighbors(cell);
        let costs: Vec<Option<f64>> = sides.iter().map(|&n| self.step(t, n)).collect();
        out.extend(sides.iter().zip(&costs).filter_map(|(&n, c)| Some((n, (*c)?))));
        if self.diagonal {
            for (i, n) in t.grid.diagonals(cell).into_iter().enumerate() {
                if costs[i].is_some()
                    && costs[(i + 1) % costs.len()].is_some()
                    && let Some(cost) = self.step(t, n)
                {
                    out.push((n, cost * std::f64::consts::SQRT_2));
                }
            }
        }
    }

    /// Dijkstra from a cell, or A* when there is a goal. Gives for every cell reached its cost and the cell before it.
    fn search(&self, t: &Tiles, from: TileCell, goal: Option<TileCell>) -> HashMap<TileCell, (f64, TileCell)> {
        let cheapest = self.cost.values().copied().fold(1.0, f64::min);
        let left = |cell: TileCell| match goal {
            Some(goal) if self.diagonal && !t.grid.diagonals(cell).is_empty() => {
                let steps = t.grid.distance(cell, goal, false) as f64;
                let corners = steps - t.grid.distance(cell, goal, true) as f64;
                (steps - corners * (2.0 - std::f64::consts::SQRT_2)) * cheapest
            }
            Some(goal) => t.grid.distance(cell, goal, false) as f64 * cheapest,
            None => 0.0,
        };
        // Costs in the queue as whole numbers of a millionth: ordered, and the same on every machine.
        let key = |cost: f64| (cost * 1e6).round() as u64;
        let mut seen = HashMap::from([(from, (0.0, from))]);
        let mut done = HashSet::new();
        let mut queue = BinaryHeap::from([Reverse((key(left(from)), 0u64, from))]);
        let mut order = 0u64;
        let mut near = Vec::new();
        while let Some(Reverse((_, _, cell))) = queue.pop() {
            if !done.insert(cell) {
                continue;
            }
            if Some(cell) == goal || done.len() >= self.max_cells {
                break;
            }
            let cost = seen[&cell].0;
            self.around(t, cell, &mut near);
            for &(next, step) in &near {
                let total = cost + step;
                if total > self.max_cost + 1e-9 || seen.get(&next).is_some_and(|s| s.0 <= total) {
                    continue;
                }
                seen.insert(next, (total, cell));
                order += 1;
                queue.push(Reverse((key(total + left(next)), order, next)));
            }
        }
        seen
    }
}

/// `variants[mask]` maps a mask of neighbours to an atlas tile. The changed cell and those around it are recomputed from
/// one snapshot.
fn autotile(t: &mut Tiles, cell: TileCell, connected: Table, variants: Table, l: usize) -> LuaResult<usize> {
    let mut family: HashSet<u32> = connected.sequence_values::<u32>().collect::<LuaResult<_>>()?;
    if family.iter().any(|&id| id == 0 || !t.valid_id(id)) {
        return Err(rt("tilemap:autotile: connected tile ids must be nonzero and in the tilesets"));
    }
    let around = |cell: TileCell| t.grid.neighbors(cell).into_iter().chain(t.grid.diagonals(cell)).collect::<Vec<_>>();
    let most = (1u32 << around(cell).len()) - 1;
    let mut rules = HashMap::new();
    for entry in variants.pairs::<u32, u32>() {
        let (mask, id) = entry?;
        if mask > most || id == 0 || !t.valid_id(id) {
            return Err(rt(format!("tilemap:autotile: masks must be 0..{most} and tile ids must be nonzero and in the tilesets")));
        }
        family.insert(id);
        rules.insert(mask, id);
    }
    let mut edits = Vec::new();
    for cell in std::iter::once(cell).chain(around(cell)) {
        let raw = t.raw(l, cell.0, cell.1);
        if !family.contains(&(raw & TILE_ID_MASK)) {
            continue;
        }
        let mask =
            around(cell).into_iter().enumerate().filter(|(_, n)| family.contains(&t.get(l, n.0, n.1))).fold(0u32, |m, (i, _)| m | 1 << i);
        let tile = *rules.get(&mask).ok_or_else(|| rt(format!("tilemap:autotile: no variant for mask {mask}")))?;
        edits.push((cell, tile));
    }
    for &((c, r), tile) in &edits {
        if let Some(Some(sparse)) = t.sparse.get_mut(l) {
            sparse.insert((c, r), tile);
        } else {
            t.layers[l].1[r as usize * t.columns + c as usize] = tile;
        }
    }
    Ok(edits.len())
}

pub(super) fn add_methods<M: UserDataMethods<LuaTilemap>>(m: &mut M) {
    m.add_method("cell", |_, t, (Num(x), Num(y)): (Num, Num)| {
        let (c, r) = t.tiles.grid.cell_at(spark_core::Vec2::new(x, y));
        Ok((c.saturating_add(1), r.saturating_add(1)))
    });
    m.add_method("cell_center", |_, t, (c, r, opts): (i64, i64, Option<Table>)| {
        let what = "tilemap:cell_center";
        let p = Placement::read(what, opts)?.apply(t.tiles.grid.center(cell_of(c, r, what)?));
        Ok((p.x, p.y))
    });
    m.add_method("cell_corners", |lua, t, (c, r, opts): (i64, i64, Option<Table>)| {
        let what = "tilemap:cell_corners";
        let place = Placement::read(what, opts)?;
        let points = t.tiles.grid.outline(cell_of(c, r, what)?);
        lua.create_sequence_from(points.into_iter().flat_map(|p| place.apply(p).to_array()))
    });
    m.add_method("neighbors", |lua, t, (c, r, opts): (i64, i64, Option<Table>)| {
        let what = "tilemap:neighbors";
        let (cell, diagonal) = (cell_of(c, r, what)?, diagonal(opts.as_ref(), what)?);
        let sides = t.tiles.grid.neighbors(cell);
        let corners = if diagonal { t.tiles.grid.diagonals(cell) } else { Vec::new() };
        cell_list(lua, sides.into_iter().chain(corners).filter(|&n| t.tiles.inside(n)))
    });
    m.add_method("distance", |_, t, (c0, r0, c1, r1, opts): (i64, i64, i64, i64, Option<Table>)| {
        let what = "tilemap:distance";
        Ok(t.tiles.grid.distance(cell_of(c0, r0, what)?, cell_of(c1, r1, what)?, diagonal(opts.as_ref(), what)?))
    });
    m.add_method("line", |lua, t, (c0, r0, c1, r1): (i64, i64, i64, i64)| {
        let what = "tilemap:line";
        let (from, to) = (cell_of(c0, r0, what)?, cell_of(c1, r1, what)?);
        if t.tiles.grid.distance(from, to, true) > MAX_CELLS {
            return Err(rt(format!("{what}: the line is longer than {MAX_CELLS} cells")));
        }
        cell_list(lua, t.tiles.grid.line(from, to).into_iter().filter(|&n| t.tiles.inside(n)))
    });
    m.add_method("range", |lua, t, (c, r, steps, opts): (i64, i64, i64, Option<Table>)| {
        let what = "tilemap:range";
        let (cell, diagonal) = (cell_of(c, r, what)?, diagonal(opts.as_ref(), what)?);
        if !(0..=500).contains(&steps) {
            return Err(rt(format!("{what}: expected 0 to 500 steps, got {steps}")));
        }
        let (a, b) = t.tiles.grid.straight(cell);
        let mut out: Vec<_> = (-steps..=steps)
            .flat_map(|y| (-steps..=steps).map(move |x| (a + x, b + y)))
            .map(|n| t.tiles.grid.from_straight(n))
            .filter(|&n| t.tiles.inside(n) && t.tiles.grid.distance(cell, n, diagonal) <= steps)
            .collect();
        out.sort_unstable_by_key(|&(c, r)| (r, c));
        cell_list(lua, out)
    });
    m.add_method("find", |lua, t, (tile, layer): (Value, Option<String>)| {
        let what = "tilemap:find";
        let l = layer_index(&t.tiles, layer, what)?;
        let wanted: HashSet<u32> = match &tile {
            Value::Table(list) => list.clone().sequence_values::<u32>().collect::<LuaResult<_>>()?,
            v => HashSet::from([to_num(v, what)? as u32]),
        };
        let mut cells = t.tiles.cells(l);
        cells.retain(|c| wanted.contains(&t.tiles.get(l, c.0, c.1)));
        if cells.len() > MAX_CELLS as usize {
            return Err(rt(format!("{what}: over {MAX_CELLS} cells")));
        }
        cell_list(lua, cells)
    });
    m.add_method("path", |lua, t, (c0, r0, c1, r1, opts): (i64, i64, i64, i64, Option<Table>)| {
        let what = "tilemap:path";
        let (from, to) = (cell_of(c0, r0, what)?, cell_of(c1, r1, what)?);
        let walk = Walk::read(&t.tiles, opts, what)?;
        if walk.step(&t.tiles, to).is_none() {
            return Ok((None, None));
        }
        let seen = walk.search(&t.tiles, from, Some(to));
        let Some(&(cost, _)) = seen.get(&to) else { return Ok((None, None)) };
        let mut path = vec![to];
        let mut at = to;
        while at != from {
            at = seen[&at].1;
            path.push(at);
        }
        path.reverse();
        Ok((Some(cell_list(lua, path)?), Some(cost)))
    });
    m.add_method("reachable", |lua, t, (c, r, budget, opts): (i64, i64, Value, Option<Table>)| {
        let what = "tilemap:reachable";
        let from = cell_of(c, r, what)?;
        let mut walk = Walk::read(&t.tiles, opts, what)?;
        walk.max_cost = f64::from(non_negative(to_num(&budget, &format!("{what}: cost"))?, what)?);
        let mut cells: Vec<_> = walk.search(&t.tiles, from, None).into_iter().map(|(cell, (cost, _))| (cell, cost)).collect();
        cells.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then((a.0.1, a.0.0).cmp(&(b.0.1, b.0.0))));
        let out = lua.create_table()?;
        for (i, (cell, cost)) in cells.into_iter().enumerate() {
            let entry = cell_table(lua, cell)?;
            entry.raw_set("cost", cost)?;
            out.raw_set(i + 1, entry)?;
        }
        Ok(out)
    });
    m.add_method_mut("autotile", |_, t, (c, r, connected, variants, layer): (i64, i64, Table, Table, Option<String>)| {
        let l = layer_index(&t.tiles, layer, "tilemap:autotile")?;
        let cell = cell_of(c, r, "tilemap:autotile")?;
        autotile(&mut t.tiles, cell, connected, variants, l)
    });
}

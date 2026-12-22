//! Walls of a tile map: the static XY body of its solid cells and the box that `tilemap:move` slides along them.

use std::collections::{BTreeMap, HashSet};

use spark_core::physics2d::Outline2d;
use spark_core::tilegrid::{TileCell, TileLayout};
use spark_core::{ColliderPart2d, Shape2d, Vec2};

use super::{TILE_ID_MASK, Tiles};

/// Compound geometry of one static body. Maps above this can bake layers into separate bodies.
const MAX_COLLISION_PARTS: usize = 32_768;
/// Steps of one `tilemap:move` (a move of 5000 square tiles).
const MAX_MOVE_STEPS: f32 = 10_000.0;
/// Steps times tiles under the box of one `tilemap:move`.
const MAX_MOVE_WORK: f32 = 2_000_000.0;
/// Pushes out of walls in one step: enough for a corner between two of them.
const PUSHES: usize = 6;

/// What a moving box touched.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Hits {
    pub left: bool,
    pub right: bool,
    pub up: bool,
    pub down: bool,
}

/// One merged solid rectangle in cell coordinates: `((x0, x1), (y0, y1))` with exclusive ends.
type CellRect = ((i64, i64), (i64, i64));

/// Merges solid cells `(row, column)`, sorted by row then column, into as few axis-aligned rectangles as possible:
/// horizontal runs first, then identical runs in adjacent rows. Collision baking and the shadow occluders of
/// `draw.tilemap` both use this one merge.
pub(super) fn merge_cells(cells: &[(i64, i64)]) -> Result<Vec<CellRect>, String> {
    let mut rects = Vec::new();
    let mut active = BTreeMap::<(i64, i64), (i64, i64)>::new();
    for row in cells.chunk_by(|a, b| a.0 == b.0) {
        let y = row[0].0;
        let y1 = y.checked_add(1).ok_or("row is too large")?;
        let mut next = BTreeMap::new();
        for run in row.chunk_by(|a, b| a.1.checked_add(1) == Some(b.1)) {
            let key = (run[0].1, run[run.len() - 1].1.checked_add(1).ok_or("column is too large")?);
            let mut start = y;
            if let Some(old) = active.remove(&key) {
                if old.1 == y {
                    start = old.0
                } else {
                    rects.push((key, old));
                }
            }
            next.insert(key, (start, y1));
        }
        for (x, ys) in active {
            rects.push((x, ys));
        }
        active = next;
    }
    for (x, ys) in active {
        rects.push((x, ys));
    }
    Ok(rects)
}

/// How far to move the box `min..max` to leave a convex polygon, by the shortest way. Sides listed in `closed` lie
/// against another wall and never push.
fn push_out(min: Vec2, max: Vec2, polygon: &[Vec2], closed: &[bool]) -> Option<Vec2> {
    let (center, half) = ((min + max) * 0.5, (max - min) * 0.5);
    let mut best: Option<(f32, Vec2)> = None;
    let mut test = |axis: Vec2, open: bool| {
        // Leaving along `axis`: the near end of the box has to pass the far end of the polygon.
        let far = polygon.iter().map(|p| p.dot(axis)).fold(f32::NEG_INFINITY, f32::max);
        let depth = far - (center.dot(axis) - half.dot(axis.abs()));
        if depth <= 1e-3 {
            return false;
        }
        if open && best.is_none_or(|(d, _)| depth < d) {
            best = Some((depth, axis * depth));
        }
        true
    };
    for axis in [Vec2::X, Vec2::NEG_X, Vec2::Y, Vec2::NEG_Y] {
        if !test(axis, true) {
            return None;
        }
    }
    for i in 0..polygon.len() {
        let side = polygon[(i + 1) % polygon.len()] - polygon[i];
        // The corners go clockwise with Y down, so the outside is on the left of a side.
        let out = Vec2::new(side.y, -side.x).normalize_or_zero();
        if out != Vec2::ZERO && !test(out, !closed[i]) {
            return None;
        }
    }
    best.map(|(_, push)| push)
}

impl Tiles {
    fn solid_cells(&self, l: usize) -> Vec<TileCell> {
        let solid = |id: u32| self.solid.contains(&(id & TILE_ID_MASK));
        if let Some(Some(sparse)) = self.sparse.get(l) {
            let mut cells: Vec<_> = sparse.iter().filter_map(|(&cell, &id)| solid(id).then_some(cell)).collect();
            cells.sort_unstable_by_key(|&(c, r)| (r, c));
            cells
        } else {
            let columns = self.columns.max(1);
            let at = |i: usize| ((i % columns) as i64, (i / columns) as i64);
            self.layers[l].1.iter().enumerate().filter(|&(_, &id)| solid(id)).map(|(i, _)| at(i)).collect()
        }
    }

    /// The solid cells of the layers as few convex shapes. Graphics flips, parallax and tileset artwork offsets never
    /// affect the grid. Layer/group offsets do.
    pub(super) fn collider_parts(&self, layers: impl Iterator<Item = usize>, scale: f32) -> Result<Vec<ColliderPart2d>, String> {
        let mut parts = Vec::new();
        for l in layers {
            let offset = self.layer_meta.get(l).copied().unwrap_or_default().offset;
            let cells = self.solid_cells(l);
            match self.grid.layout() {
                TileLayout::Orthogonal => self.boxes(&cells, offset, scale, &mut parts)?,
                TileLayout::Isometric | TileLayout::Staggered => {
                    // Along the sides of the diamonds the cells are a square grid.
                    let mut straight: Vec<_> = cells
                        .into_iter()
                        .map(|c| {
                            let (a, b) = self.grid.straight(c);
                            (b, a)
                        })
                        .collect();
                    straight.sort_unstable();
                    for ((a0, a1), (b0, b1)) in merge_cells(&straight)? {
                        polygon(&self.grid.block((a0, b0), (a1, b1)), offset, scale, &mut parts)?;
                    }
                }
                TileLayout::Hexagonal => self.hexagons(&cells, offset, scale, &mut parts)?,
            }
        }
        Ok(parts)
    }

    fn boxes(&self, cells: &[TileCell], offset: Vec2, scale: f32, parts: &mut Vec<ColliderPart2d>) -> Result<(), String> {
        let tile = self.grid.tile();
        let rows: Vec<_> = cells.iter().map(|&(c, r)| (r, c)).collect();
        for (x, ys) in merge_cells(&rows)? {
            let center = |a: i64, b: i64, tile: f32, offset: f32| {
                ((a as f64 * 0.5 + b as f64 * 0.5) * f64::from(tile) + f64::from(offset)) * f64::from(scale)
            };
            let size = tile * scale * Vec2::new((i128::from(x.1) - i128::from(x.0)) as f32, (i128::from(ys.1) - i128::from(ys.0)) as f32);
            let position = Vec2::new(center(x.0, x.1, tile.x, offset.x) as f32, center(ys.0, ys.1, tile.y, offset.y) as f32);
            let shape = Shape2d::Box { size };
            let (min, max) = (position - size * 0.5, position + size * 0.5);
            if !shape.is_valid() || !min.is_finite() || !max.is_finite() || !max.cmpgt(min).all() {
                return Err(UNFIT.into());
            }
            add(ColliderPart2d { shape, position, rotation: 0.0 }, parts)?;
        }
        Ok(())
    }

    /// One hexagon per cell of the edge of a wall. Behind the edge a whole line of cells becomes one shape: the notches
    /// between its cells lie in cells that are solid too.
    fn hexagons(&self, cells: &[TileCell], offset: Vec2, scale: f32, parts: &mut Vec<ColliderPart2d>) -> Result<(), String> {
        let all: HashSet<TileCell> = cells.iter().copied().collect();
        let inner = |cell: TileCell| self.grid.neighbors(cell).iter().all(|n| all.contains(n));
        // Cells of a row (of a column when columns are moved) share sides.
        let next = |(c, r): TileCell| if self.grid.columns_move() { (c, r.saturating_add(1)) } else { (c.saturating_add(1), r) };
        let before = |(c, r): TileCell| if self.grid.columns_move() { (c, r.saturating_sub(1)) } else { (c.saturating_sub(1), r) };
        for &cell in cells {
            let first = self.grid.outline(cell);
            if !inner(cell) {
                polygon(&first, offset, scale, parts)?;
            } else if !(all.contains(&before(cell)) && inner(before(cell))) {
                let mut last = cell;
                while next(last) != last && all.contains(&next(last)) && inner(next(last)) {
                    last = next(last);
                }
                let mut points = first;
                points.extend(self.grid.outline(last));
                polygon(&points, offset, scale, parts)?;
            }
        }
        Ok(())
    }

    fn is_wall(&self, layer: usize, cell: TileCell) -> bool {
        self.solid.contains(&self.get(layer, cell.0, cell.1))
    }

    /// A solid tile touches the open box.
    fn blocked(&self, min: Vec2, max: Vec2) -> bool {
        let tile = self.grid.tile();
        self.runtime_layers(None).any(|layer| {
            let offset = self.layer_meta.get(layer).copied().unwrap_or_default().offset;
            let lo = ((min - offset) / tile).floor();
            let hi = ((max - offset) / tile).ceil();
            (lo.y as i64..hi.y as i64).any(|r| (lo.x as i64..hi.x as i64).any(|c| self.is_wall(layer, (c, r))))
        })
    }

    /// Boundary of the first tile hit by an axis-aligned step, including layer offsets.
    fn blocking_edge(&self, p: Vec2, size: Vec2, delta: f32, axis: usize) -> Option<f32> {
        let tile = self.grid.tile();
        let mut next = p;
        next[axis] += delta;
        let mut edge: Option<f32> = None;
        for layer in self.runtime_layers(None) {
            let offset = self.layer_meta.get(layer).copied().unwrap_or_default().offset;
            let lo = ((next - offset) / tile).floor();
            let hi = ((next + size - offset) / tile).ceil();
            for r in lo.y as i64..hi.y as i64 {
                for c in lo.x as i64..hi.x as i64 {
                    if !self.is_wall(layer, (c, r)) {
                        continue;
                    }
                    let tile_min = offset + Vec2::new(c as f32 * tile.x, r as f32 * tile.y);
                    let candidate = if delta > 0.0 { tile_min[axis] - size[axis] } else { tile_min[axis] + tile[axis] };
                    if (candidate - p[axis]) * delta < -1e-4 || (candidate - p[axis]).abs() > delta.abs() + 1e-3 {
                        continue;
                    }
                    edge = Some(match edge {
                        Some(previous) if delta > 0.0 => previous.min(candidate),
                        Some(previous) => previous.max(candidate),
                        None => candidate,
                    });
                }
            }
        }
        edge
    }

    /// Moves a box (top-left `at`) by `by` and stops at solid tiles: one axis after the other on a square map, sliding
    /// along the slanted sides on every other.
    pub(super) fn slide(&self, at: Vec2, size: Vec2, by: Vec2) -> Result<(Vec2, Hits), String> {
        let tile = self.grid.tile();
        let square = self.grid.layout() == TileLayout::Orthogonal;
        // Never further than half a tile (a quarter, where the corners are sharp) at once: nothing is skipped. A move of
        // thousands of tiles in one call (or a box of thousands of tiles) is a mistake, not something to do slowly or to
        // cut short.
        let steps = ((by.abs() / tile).max_element() * if square { 2.0 } else { 4.0 }).ceil().max(1.0);
        let cells = ((size / tile).ceil() + if square { 1.0 } else { 3.0 }).element_product();
        if steps > MAX_MOVE_STEPS || steps * cells * self.layers.len().max(1) as f32 > MAX_MOVE_WORK {
            return Err(format!(
                "tilemap:move: moving {} x {} by ({}, {}) on tiles of {} x {} is too much for one call; move less at once",
                size.x, size.y, by.x, by.y, tile.x, tile.y
            ));
        }
        let d = by / steps;
        let (mut p, mut hits) = (at, Hits::default());
        for _ in 0..steps as usize {
            if !square {
                p = self.slide_slanted(p, size, d, &mut hits);
                continue;
            }
            let x = Vec2::new(p.x + d.x, p.y);
            if d.x != 0.0 && self.blocked(x, x + size) {
                // Flush with the tile.
                let edge = self.blocking_edge(p, size, d.x, 0).unwrap_or(p.x);
                let flush = Vec2::new(edge, p.y);
                if !self.blocked(flush, flush + size) && (edge - p.x).abs() <= d.x.abs() + 1e-3 {
                    p = flush;
                }
                if d.x > 0.0 { hits.right = true } else { hits.left = true }
            } else {
                p = x;
            }
            let y = Vec2::new(p.x, p.y + d.y);
            if d.y != 0.0 && self.blocked(y, y + size) {
                let edge = self.blocking_edge(p, size, d.y, 1).unwrap_or(p.y);
                let flush = Vec2::new(p.x, edge);
                if !self.blocked(flush, flush + size) && (edge - p.y).abs() <= d.y.abs() + 1e-3 {
                    p = flush;
                }
                if d.y > 0.0 { hits.down = true } else { hits.up = true }
            } else {
                p = y;
            }
        }
        Ok((p, hits))
    }

    /// The deepest wall in the box and the way out of it.
    fn deepest(&self, min: Vec2, size: Vec2) -> Option<Vec2> {
        let mut deepest: Option<Vec2> = None;
        for layer in self.runtime_layers(None) {
            let offset = self.layer_meta.get(layer).copied().unwrap_or_default().offset;
            let min = min - offset;
            for cell in self.grid.visible(min, min + size, self.extent(layer)).into_iter().flat_map(|run| run.cells()) {
                if !self.is_wall(layer, cell) {
                    continue;
                }
                let center = self.grid.center(cell);
                let corners: Vec<Vec2> = self.grid.corners().into_iter().map(|p| center + p).collect();
                let closed: Vec<bool> = self.grid.neighbors(cell).into_iter().map(|n| self.is_wall(layer, n)).collect();
                if let Some(push) = push_out(min, min + size, &corners, &closed)
                    && deepest.is_none_or(|d| push.length_squared() > d.length_squared())
                {
                    deepest = Some(push);
                }
            }
        }
        deepest
    }

    fn slide_slanted(&self, from: Vec2, size: Vec2, by: Vec2, hits: &mut Hits) -> Vec2 {
        let mut p = from + by;
        for _ in 0..PUSHES {
            let Some(push) = self.deepest(p, size) else { return p };
            p += push;
            let way = push.normalize_or_zero();
            // A side of a hexagon or a diamond counts for both directions it faces.
            hits.left |= way.x > 0.3;
            hits.right |= way.x < -0.3;
            hits.up |= way.y > 0.3;
            hits.down |= way.y < -0.3;
        }
        // Squeezed between walls: stay.
        if self.deepest(p, size).is_some() { from } else { p }
    }
}

const UNFIT: &str = "tile collision shapes cannot be represented at this scale and offset";

fn add(part: ColliderPart2d, parts: &mut Vec<ColliderPart2d>) -> Result<(), String> {
    if parts.len() == MAX_COLLISION_PARTS {
        return Err(format!("over {MAX_COLLISION_PARTS} tile collision shapes; bake smaller maps or separate layers"));
    }
    parts.push(part);
    Ok(())
}

/// A convex wall. Its corners are kept relative to its middle, so they stay exact far from the origin.
fn polygon(points: &[Vec2], offset: Vec2, scale: f32, parts: &mut Vec<ColliderPart2d>) -> Result<(), String> {
    let middle = points.iter().sum::<Vec2>() / points.len().max(1) as f32;
    let corners: Vec<Vec2> = points.iter().map(|&p| (p - middle) * scale).collect();
    let position = (middle + offset) * scale;
    let outline = Outline2d::new(&corners).ok().filter(|_| position.is_finite()).ok_or(UNFIT)?;
    add(ColliderPart2d { shape: Shape2d::Polygon { points: outline }, position, rotation: 0.0 }, parts)
}

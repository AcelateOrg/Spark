//! Where the cells of a 2D tile map are: square, isometric, staggered and hexagonal grids as Tiled lays them out.
//!
//! Cells are zero-based `(column, row)` pairs and may be negative; places are pixels of the map, Y down. The map loader,
//! `draw.tilemap`, the collision of maps and the editor all read this one description, so a tile is drawn, hit and
//! painted in the same place.

use std::collections::BTreeMap;

use glam::{Vec2, Vec2Swizzles};

/// Column and row of a cell.
pub type TileCell = (i64, i64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TileLayout {
    #[default]
    Orthogonal,
    /// Diamonds; columns run down to the right, rows down to the left.
    Isometric,
    /// Diamonds in rows (or columns), every second one moved by half a tile.
    Staggered,
    /// Six-sided cells in rows (or columns), every second one moved by half a tile.
    Hexagonal,
}

impl TileLayout {
    pub const ALL: [Self; 4] = [Self::Orthogonal, Self::Isometric, Self::Staggered, Self::Hexagonal];

    /// The name Tiled writes as `orientation`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Orthogonal => "orthogonal",
            Self::Isometric => "isometric",
            Self::Staggered => "staggered",
            Self::Hexagonal => "hexagonal",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.name() == name)
    }

    /// Whether every second row or column is moved.
    pub fn staggers(self) -> bool {
        matches!(self, Self::Staggered | Self::Hexagonal)
    }
}

/// The grid of one map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileGrid {
    layout: TileLayout,
    tile: Vec2,
    /// Length of the straight side of a hexagon along the stagger axis (0 for every other layout).
    side: f32,
    /// Columns are moved instead of rows.
    columns_move: bool,
    /// The even ones are moved instead of the odd ones.
    even_moves: bool,
    /// Left edge of the diamond of cell (0, 0) of an isometric map plus half a tile.
    left: f32,
}

impl Default for TileGrid {
    fn default() -> Self {
        Self::square(Vec2::splat(16.0))
    }
}

/// One run of cells that are drawn from left to right without covering each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRun {
    pub first: TileCell,
    pub step: TileCell,
    pub count: i64,
}

impl TileRun {
    pub fn cells(self) -> impl DoubleEndedIterator<Item = TileCell> + use<> {
        (0..self.count).map(move |i| (self.first.0 + self.step.0 * i, self.first.1 + self.step.1 * i))
    }
}

fn odd(i: i64) -> i64 {
    i & 1
}

impl TileGrid {
    pub fn square(tile: Vec2) -> Self {
        Self { layout: TileLayout::Orthogonal, tile, side: 0.0, columns_move: false, even_moves: false, left: 0.0 }
    }

    /// `rows` is the height the map file names: it decides where an isometric map begins on the X axis.
    pub fn isometric(tile: Vec2, rows: usize) -> Self {
        Self { layout: TileLayout::Isometric, left: rows as f32 * tile.x * 0.5, ..Self::square(tile) }
    }

    /// A staggered or hexagonal grid. Tiled rounds the tiles of both down to even sizes. `side` is used by hexagons only.
    pub fn staggered(layout: TileLayout, tile: Vec2, columns_move: bool, even_moves: bool, side: f32) -> Self {
        let tile = (tile * 0.5).floor().max(Vec2::ONE) * 2.0;
        let longest = if columns_move { tile.x } else { tile.y };
        let side = if layout == TileLayout::Hexagonal { side.clamp(0.0, longest) } else { 0.0 };
        Self { layout, tile, side, columns_move, even_moves, left: 0.0 }
    }

    /// The grid that the keys of a Tiled map describe. Absent keys mean what Tiled means by them.
    pub fn from_tiled(
        orientation: Option<&str>,
        tile: Vec2,
        rows: usize,
        axis: Option<&str>,
        index: Option<&str>,
        side: f32,
    ) -> Result<Self, String> {
        let name = orientation.unwrap_or("orthogonal");
        let layout = TileLayout::parse(name)
            .ok_or_else(|| format!("unknown map orientation '{name}' (use orthogonal, isometric, staggered or hexagonal)"))?;
        if !tile.is_finite() || tile.min_element() <= 0.0 {
            return Err("the tiles of the map have no size".into());
        }
        Ok(match layout {
            TileLayout::Orthogonal => Self::square(tile),
            TileLayout::Isometric => Self::isometric(tile, rows),
            TileLayout::Staggered | TileLayout::Hexagonal => {
                let columns = match axis.unwrap_or("y") {
                    "x" => true,
                    "y" => false,
                    other => return Err(format!("staggeraxis must be x or y, got '{other}'")),
                };
                let even = match index.unwrap_or("odd") {
                    "even" => true,
                    "odd" => false,
                    other => return Err(format!("staggerindex must be odd or even, got '{other}'")),
                };
                if !side.is_finite() || side < 0.0 {
                    return Err("hexsidelength must be a finite number of 0 or more".into());
                }
                Self::staggered(layout, tile, columns, even, side)
            }
        })
    }

    pub fn layout(&self) -> TileLayout {
        self.layout
    }

    /// Size of the box around one cell.
    pub fn tile(&self) -> Vec2 {
        self.tile
    }

    pub fn side(&self) -> f32 {
        self.side
    }

    /// Whether columns are moved by the stagger (`staggeraxis = "x"`) instead of rows.
    pub fn columns_move(&self) -> bool {
        self.columns_move
    }

    pub fn even_moves(&self) -> bool {
        self.even_moves
    }

    /// Width of the slanted parts left and right of the straight side, and height of those above and below it.
    fn slant(&self) -> Vec2 {
        let side = if self.columns_move { Vec2::new(self.side, 0.0) } else { Vec2::new(0.0, self.side) };
        (self.tile - side) * 0.5
    }

    /// 1 when this row or column is a moved one.
    fn moved(&self, i: i64) -> i64 {
        odd(i) ^ i64::from(self.even_moves)
    }

    /// Top-left corner of the box around a cell.
    pub fn origin(&self, (c, r): TileCell) -> Vec2 {
        let (x, y) = (c as f32, r as f32);
        match self.layout {
            TileLayout::Orthogonal => Vec2::new(x, y) * self.tile,
            TileLayout::Isometric => {
                let half = self.tile * 0.5;
                Vec2::new((c - r) as f32 * half.x + self.left - half.x, (c + r) as f32 * half.y)
            }
            TileLayout::Staggered | TileLayout::Hexagonal if self.columns_move => {
                let step = self.slant().x + self.side;
                Vec2::new(x * step, (y + self.moved(c) as f32 * 0.5) * self.tile.y)
            }
            TileLayout::Staggered | TileLayout::Hexagonal => {
                let step = self.slant().y + self.side;
                Vec2::new((x + self.moved(r) as f32 * 0.5) * self.tile.x, y * step)
            }
        }
    }

    pub fn center(&self, cell: TileCell) -> Vec2 {
        self.origin(cell) + self.tile * 0.5
    }

    /// Corners of any cell relative to its center, clockwise from the top (from the top left when the top is a side).
    /// Side `i` lies between corners `i` and `i + 1` and faces neighbour `i` of [`Self::neighbors`].
    pub fn corners(&self) -> Vec<Vec2> {
        let h = self.tile * 0.5;
        let s = self.side * 0.5;
        match self.layout {
            TileLayout::Orthogonal => vec![-h, Vec2::new(h.x, -h.y), h, Vec2::new(-h.x, h.y)],
            TileLayout::Hexagonal if self.columns_move => vec![
                Vec2::new(-s, -h.y),
                Vec2::new(s, -h.y),
                Vec2::new(h.x, 0.0),
                Vec2::new(s, h.y),
                Vec2::new(-s, h.y),
                Vec2::new(-h.x, 0.0),
            ],
            TileLayout::Hexagonal => vec![
                Vec2::new(0.0, -h.y),
                Vec2::new(h.x, -s),
                Vec2::new(h.x, s),
                Vec2::new(0.0, h.y),
                Vec2::new(-h.x, s),
                Vec2::new(-h.x, -s),
            ],
            _ => vec![Vec2::new(0.0, -h.y), Vec2::new(h.x, 0.0), Vec2::new(0.0, h.y), Vec2::new(-h.x, 0.0)],
        }
    }

    /// Corners of a cell in the map, without the doubled ones of a hexagon that has no straight side.
    pub fn outline(&self, cell: TileCell) -> Vec<Vec2> {
        let center = self.center(cell);
        let mut points: Vec<Vec2> = self.corners().into_iter().map(|p| center + p).collect();
        points.dedup();
        if points.len() > 3 && points.first() == points.last() {
            points.pop();
        }
        points
    }

    /// How far a point is from the center of a cell: 1 on its edge, less inside.
    fn reach(&self, from_center: Vec2) -> f32 {
        let p = from_center.abs();
        let (h, slant) = (self.tile * 0.5, self.slant());
        let sides = (p.x / h.x).max(p.y / h.y);
        // The slanted edge runs from (h.x, h.y - slant.y) to (h.x - slant.x, h.y).
        let far = slant.y * h.x + slant.x * (h.y - slant.y);
        if far > 0.0 { sides.max((slant.y * p.x + slant.x * p.y) / far) } else { sides }
    }

    /// The cell at a point. Cells go on without an end in every direction.
    pub fn cell_at(&self, p: Vec2) -> TileCell {
        match self.layout {
            TileLayout::Orthogonal => {
                let c = (p / self.tile).floor();
                (c.x as i64, c.y as i64)
            }
            TileLayout::Isometric => {
                let q = Vec2::new((p.x - self.left) / self.tile.x, p.y / self.tile.y);
                ((q.y + q.x).floor() as i64, (q.y - q.x).floor() as i64)
            }
            TileLayout::Staggered | TileLayout::Hexagonal => {
                let step = self.slant() + if self.columns_move { Vec2::new(self.side, 0.0) } else { Vec2::new(0.0, self.side) };
                let guess = if self.columns_move {
                    let c = (p.x / step.x).floor() as i64;
                    (c, (p.y / self.tile.y).floor() as i64)
                } else {
                    let r = (p.y / step.y).floor() as i64;
                    ((p.x / self.tile.x).floor() as i64, r)
                };
                let mut best = (f32::INFINITY, guess);
                for r in guess.1.saturating_sub(1)..=guess.1.saturating_add(1) {
                    for c in guess.0.saturating_sub(1)..=guess.0.saturating_add(1) {
                        let reach = self.reach(p - self.center((c, r)));
                        if reach < best.0 {
                            best = (reach, (c, r));
                        }
                    }
                }
                best.1
            }
        }
    }

    /// Size of a map of so many cells.
    pub fn size(&self, columns: usize, rows: usize) -> Vec2 {
        let (c, r) = (columns as f32, rows as f32);
        if columns == 0 || rows == 0 {
            return Vec2::ZERO;
        }
        match self.layout {
            TileLayout::Orthogonal => Vec2::new(c, r) * self.tile,
            TileLayout::Isometric => (c + r) * 0.5 * self.tile,
            _ => {
                let slant = self.slant();
                let half = |n: usize| if n > 1 { 0.5 } else { 0.0 };
                if self.columns_move {
                    Vec2::new(c * (slant.x + self.side) + slant.x, (r + half(columns)) * self.tile.y)
                } else {
                    Vec2::new((c + half(rows)) * self.tile.x, r * (slant.y + self.side) + slant.y)
                }
            }
        }
    }

    /// Box around the cells `min..=max`, as `(min, max)` in pixels.
    pub fn span(&self, min: TileCell, max: TileCell) -> (Vec2, Vec2) {
        // One step inwards covers the other stagger of the first and last lines.
        let mut cells = vec![min, max, (min.0, max.1), (max.0, min.1)];
        if self.layout.staggers() {
            let next = (min.0 + 1).min(max.0);
            let below = (min.1 + 1).min(max.1);
            cells.extend([(next, min.1), (next, max.1), (min.0, below), (max.0, below)]);
        }
        let spots = cells.into_iter().map(|c| self.origin(c));
        let (lo, hi) = spots.fold((Vec2::INFINITY, Vec2::NEG_INFINITY), |(a, b), p| (a.min(p), b.max(p)));
        (lo, hi + self.tile)
    }

    /// Order of drawing: a cell covers those with a smaller key. Tiled has its other render orders for square maps only.
    pub fn depth(&self, (c, r): TileCell) -> (i64, i64) {
        match self.layout {
            TileLayout::Isometric => (c + r, c),
            TileLayout::Staggered | TileLayout::Hexagonal if self.columns_move => (r * 2 + self.moved(c), c),
            _ => (r, c),
        }
    }

    /// The cells whose boxes touch an area, line by line from the back to the front. `within` limits them to a finite map
    /// (first and last cell).
    pub fn visible(&self, min: Vec2, max: Vec2, within: Option<(TileCell, TileCell)>) -> Vec<TileRun> {
        if !min.is_finite() || !max.is_finite() || min.x >= max.x || min.y >= max.y {
            return Vec::new();
        }
        let (h, slant) = (self.tile * 0.5, self.slant());
        let mut runs = Vec::new();
        // First and last whole number `i` with a box `[i * step + shift, i * step + shift + size]` that touches `lo..hi`.
        let touch = |lo: f32, hi: f32, step: f32, shift: f32, size: f32| {
            (((lo - shift - size) / step).floor() as i64 + 1, ((hi - shift) / step).ceil() as i64 - 1)
        };
        let ((c0, r0), (c1, r1)) = within.unwrap_or(((i64::MIN / 4, i64::MIN / 4), (i64::MAX / 4, i64::MAX / 4)));
        let mut push = |first: TileCell, step: TileCell, count: i64| {
            if count > 0 {
                runs.push(TileRun { first, step, count });
            }
        };
        match self.layout {
            TileLayout::Orthogonal => {
                let (top, bottom) = touch(min.y, max.y, self.tile.y, 0.0, self.tile.y);
                let (left, right) = touch(min.x, max.x, self.tile.x, 0.0, self.tile.x);
                let (left, right) = (left.max(c0), right.min(c1));
                for r in top.max(r0)..=bottom.min(r1) {
                    push((left, r), (1, 0), right - left + 1);
                }
            }
            TileLayout::Isometric => {
                // Lines of equal `c + r`; along one of them `c - r` grows by two.
                let (top, bottom) = touch(min.y, max.y, h.y, 0.0, self.tile.y);
                let (left, right) = touch(min.x, max.x, h.x, self.left - h.x, self.tile.x);
                for sum in top.max(c0 + r0)..=bottom.min(c1 + r1) {
                    let low = left.max(2 * c0 - sum).max(sum - 2 * r1);
                    let high = right.min(2 * c1 - sum).min(sum - 2 * r0);
                    let low = low + odd(low ^ sum);
                    push(((sum + low) / 2, (sum - low) / 2), (1, -1), (high - low).div_euclid(2) + 1);
                }
            }
            _ if self.columns_move => {
                let (left, right) = touch(min.x, max.x, slant.x + self.side, 0.0, self.tile.x);
                let (left, right) = (left.max(c0), right.min(c1));
                let (top, bottom) = touch(min.y, max.y, h.y, 0.0, self.tile.y);
                for line in top.max(r0.saturating_mul(2))..=bottom.min(r1.saturating_mul(2) + 1) {
                    // Columns whose shift is the parity of the line.
                    let first = left + (self.moved(left) ^ odd(line));
                    push((first, line.div_euclid(2)), (2, 0), (right - first).div_euclid(2) + 1);
                }
            }
            _ => {
                let (top, bottom) = touch(min.y, max.y, slant.y + self.side, 0.0, self.tile.y);
                for r in top.max(r0)..=bottom.min(r1) {
                    let (left, right) = touch(min.x, max.x, self.tile.x, self.moved(r) as f32 * h.x, self.tile.x);
                    let (left, right) = (left.max(c0), right.min(c1));
                    push((left, r), (1, 0), right - left + 1);
                }
            }
        }
        runs
    }

    /// The cells that share a side with a cell, clockwise. The first one is above, or above to the right when there is a
    /// corner at the top.
    pub fn neighbors(&self, (c, r): TileCell) -> Vec<TileCell> {
        match self.layout {
            TileLayout::Orthogonal | TileLayout::Isometric => vec![(c, r - 1), (c + 1, r), (c, r + 1), (c - 1, r)],
            TileLayout::Staggered if self.columns_move => {
                let m = self.moved(c);
                vec![(c + 1, r + m - 1), (c + 1, r + m), (c - 1, r + m), (c - 1, r + m - 1)]
            }
            TileLayout::Staggered => {
                let m = self.moved(r);
                vec![(c + m, r - 1), (c + m, r + 1), (c + m - 1, r + 1), (c + m - 1, r - 1)]
            }
            TileLayout::Hexagonal if self.columns_move => {
                let m = self.moved(c);
                vec![(c, r - 1), (c + 1, r + m - 1), (c + 1, r + m), (c, r + 1), (c - 1, r + m), (c - 1, r + m - 1)]
            }
            TileLayout::Hexagonal => {
                let m = self.moved(r);
                vec![(c + m, r - 1), (c + 1, r), (c + m, r + 1), (c + m - 1, r + 1), (c - 1, r), (c + m - 1, r - 1)]
            }
        }
    }

    /// The cells that touch a cell with a corner only, clockwise from the one between the first and the second neighbour.
    /// Hexagons have none.
    pub fn diagonals(&self, (c, r): TileCell) -> Vec<TileCell> {
        match self.layout {
            TileLayout::Orthogonal | TileLayout::Isometric => vec![(c + 1, r - 1), (c + 1, r + 1), (c - 1, r + 1), (c - 1, r - 1)],
            TileLayout::Staggered if self.columns_move => vec![(c + 2, r), (c, r + 1), (c - 2, r), (c, r - 1)],
            TileLayout::Staggered => vec![(c + 1, r), (c, r + 2), (c - 1, r), (c, r - 2)],
            TileLayout::Hexagonal => Vec::new(),
        }
    }

    /// Coordinates without a stagger: steps along the sides of a square or diamond, axial coordinates of a hexagon.
    pub fn straight(&self, (c, r): TileCell) -> TileCell {
        let shift = i64::from(self.even_moves);
        match self.layout {
            TileLayout::Orthogonal | TileLayout::Isometric => (c, r),
            TileLayout::Staggered => {
                // Half tiles to the right and down; both diamond axes are sums of them.
                let (u, v) = if self.columns_move { (c, 2 * r + self.moved(c) - shift) } else { (2 * c + self.moved(r) - shift, r) };
                ((u + v).div_euclid(2), (v - u).div_euclid(2))
            }
            TileLayout::Hexagonal if self.columns_move => (c, r - (c - self.moved(c) + shift).div_euclid(2)),
            TileLayout::Hexagonal => (c - (r - self.moved(r) + shift).div_euclid(2), r),
        }
    }

    /// The cell of [`Self::straight`] coordinates.
    pub fn from_straight(&self, (a, b): TileCell) -> TileCell {
        let shift = i64::from(self.even_moves);
        match self.layout {
            TileLayout::Orthogonal | TileLayout::Isometric => (a, b),
            TileLayout::Staggered => {
                let (u, v) = (a - b, a + b);
                if self.columns_move {
                    (u, (v - self.moved(u) + shift).div_euclid(2))
                } else {
                    ((u - self.moved(v) + shift).div_euclid(2), v)
                }
            }
            TileLayout::Hexagonal if self.columns_move => (a, b + (a - self.moved(a) + shift).div_euclid(2)),
            TileLayout::Hexagonal => (a + (b - self.moved(b) + shift).div_euclid(2), b),
        }
    }

    /// Steps from cell to cell over their sides, or also over their corners with `diagonal`.
    pub fn distance(&self, a: TileCell, b: TileCell, diagonal: bool) -> i64 {
        let (a, b) = (self.straight(a), self.straight(b));
        let (x, y) = (b.0.saturating_sub(a.0), b.1.saturating_sub(a.1));
        if self.layout == TileLayout::Hexagonal {
            // Going along both axes at once in opposite directions costs one step.
            x.saturating_abs().max(y.saturating_abs()).max(x.saturating_add(y).saturating_abs())
        } else if diagonal {
            x.saturating_abs().max(y.saturating_abs())
        } else {
            x.saturating_abs().saturating_add(y.saturating_abs())
        }
    }

    /// The cells of a straight line, both ends included. Every cell touches the one before it.
    pub fn line(&self, from: TileCell, to: TileCell) -> Vec<TileCell> {
        let n = self.distance(from, to, true);
        let (a, b) = (self.straight(from), self.straight(to));
        let mut cells = Vec::with_capacity(n as usize + 1);
        for i in 0..=n {
            let t = if n == 0 { 0.0 } else { i as f64 / n as f64 };
            // A tiny push makes the same choice at every tie.
            let x = a.0 as f64 + (b.0 - a.0) as f64 * t + 1e-6;
            let y = a.1 as f64 + (b.1 - a.1) as f64 * t + 2e-6;
            let cell = if self.layout == TileLayout::Hexagonal {
                let z = -x - y;
                let (mut rx, mut ry, rz) = (x.round(), y.round(), z.round());
                let (dx, dy, dz) = ((rx - x).abs(), (ry - y).abs(), (rz - z).abs());
                if dx > dy && dx > dz {
                    rx = -ry - rz;
                } else if dy > dz {
                    ry = -rx - rz;
                }
                (rx as i64, ry as i64)
            } else {
                (x.round() as i64, y.round() as i64)
            };
            cells.push(self.from_straight(cell));
        }
        cells
    }

    /// Where a place of a Tiled object lies. Objects of isometric maps are stored along the axes of the tiles.
    pub fn project(&self, p: Vec2) -> Vec2 {
        if self.layout != TileLayout::Isometric {
            return p;
        }
        let t = p / self.tile.y;
        Vec2::new((t.x - t.y) * self.tile.x * 0.5 + self.left, (t.x + t.y) * self.tile.y * 0.5)
    }

    /// The opposite of [`Self::project`].
    pub fn unproject(&self, p: Vec2) -> Vec2 {
        if self.layout != TileLayout::Isometric {
            return p;
        }
        let q = Vec2::new((p.x - self.left) / self.tile.x, p.y / self.tile.y);
        Vec2::new(q.y + q.x, q.y - q.x) * self.tile.y
    }

    /// A parallelogram of cells `min..max` (the end is not included) in [`Self::straight`] coordinates. Not for hexagons.
    pub fn block(&self, min: TileCell, max: TileCell) -> [Vec2; 4] {
        let first = self.from_straight(min);
        let (right, down) = match self.layout {
            TileLayout::Orthogonal => (Vec2::new(self.tile.x, 0.0), Vec2::new(0.0, self.tile.y)),
            _ => (self.tile * 0.5, Vec2::new(-self.tile.x * 0.5, self.tile.y * 0.5)),
        };
        let start = self.origin(first) + if self.layout == TileLayout::Orthogonal { Vec2::ZERO } else { Vec2::new(self.tile.x * 0.5, 0.0) };
        let (w, h) = ((max.0 - min.0) as f32, (max.1 - min.1) as f32);
        [start, start + right * w, start + right * w + down * h, start + down * h]
    }

    /// The sides between the given cells and all others, straight pieces joined: what throws the shadow of a wall.
    pub fn borders(&self, cells: &[TileCell]) -> Vec<[Vec2; 2]> {
        let mut sorted = cells.to_vec();
        sorted.sort_unstable();
        let corners = self.corners();
        // By side and by the point it starts at, in quarter pixels: neighbouring cells round differently.
        let key = |side: usize, p: Vec2| (side, (p.y * 4.0).round() as i64, (p.x * 4.0).round() as i64);
        let mut open = BTreeMap::new();
        for &cell in cells {
            let center = self.center(cell);
            for (side, next) in self.neighbors(cell).into_iter().enumerate() {
                let (a, b) = (center + corners[side], center + corners[(side + 1) % corners.len()]);
                if a != b && sorted.binary_search(&next).is_err() {
                    open.insert(key(side, a), [a, b]);
                }
            }
        }
        let ends: std::collections::BTreeSet<_> = open.iter().map(|(k, e)| key(k.0, e[1])).collect();
        let mut out = Vec::new();
        for (k, edge) in &open {
            if ends.contains(k) {
                continue;
            }
            let mut last = edge[1];
            while let Some(more) = open.get(&key(k.0, last)) {
                last = more[1];
            }
            out.push([edge[0], last]);
        }
        out
    }
}

/// The bits of a tile id as Tiled writes it. The rest are flips and turns.
pub const TILE_ID: u32 = 0x0fff_ffff;
pub const FLIP_H: u32 = 0x8000_0000;
pub const FLIP_V: u32 = 0x4000_0000;
/// Swaps the axes of the picture. On a hexagonal map a turn by 60 degrees instead.
pub const FLIP_D: u32 = 0x2000_0000;
/// A turn by 120 degrees, on hexagonal maps only.
pub const TURN_120: u32 = 0x1000_0000;

/// A sixth of a turn, clockwise with Y down.
const SIXTH: Vec2 = Vec2::new(0.5, 0.866_025_4);

/// The picture of a tile: the places of its corners relative to the corner of its cell, and the parts of the picture seen
/// there (0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TilePicture {
    pub corners: [Vec2; 4],
    pub parts: [Vec2; 4],
}

impl TileGrid {
    /// The flags this kind of map knows.
    pub fn flags(&self) -> u32 {
        FLIP_H | FLIP_V | FLIP_D | if self.layout == TileLayout::Hexagonal { TURN_120 } else { 0 }
    }

    /// Where a picture of this size stands: on the lower left corner of the box of its cell.
    pub fn picture(&self, size: Vec2, offset: Vec2, raw: u32) -> TilePicture {
        let hex = self.layout == TileLayout::Hexagonal;
        let swap = !hex && raw & FLIP_D != 0;
        let shown = if swap { size.yx() } else { size };
        let at = offset + Vec2::new(0.0, self.tile.y - shown.y);
        let unit = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y];
        let turn = match (raw & FLIP_D != 0, raw & TURN_120 != 0) {
            _ if !hex => Vec2::X,
            (false, false) => Vec2::X,
            (true, false) => SIXTH,
            (false, true) => SIXTH.rotate(SIXTH),
            (true, true) => Vec2::NEG_X,
        };
        let corners = unit.map(|c| if turn == Vec2::X { at + c * shown } else { at + shown * 0.5 + turn.rotate((c - 0.5) * shown) });
        let parts = unit.map(|mut c| {
            // Backwards: Tiled swaps the axes first and flips after that.
            if raw & FLIP_H != 0 {
                c.x = 1.0 - c.x;
            }
            if raw & FLIP_V != 0 {
                c.y = 1.0 - c.y;
            }
            if swap { c.yx() } else { c }
        });
        TilePicture { corners, parts }
    }

    /// Box around every picture of this size, however it is flipped and turned, and around the cell itself.
    pub fn reach_of(&self, size: Vec2, offset: Vec2) -> (Vec2, Vec2) {
        [0, FLIP_D, TURN_120, FLIP_D | TURN_120]
            .into_iter()
            .filter(|raw| raw & !self.flags() == 0)
            .flat_map(|raw| self.picture(size, offset, raw).corners)
            .fold((Vec2::ZERO, self.tile), |(lo, hi), p| (lo.min(p), hi.max(p)))
    }

    /// The flags of a tile after it is turned clockwise: by 90 degrees, or by 60 on a hexagonal map.
    pub fn turned(&self, raw: u32) -> u32 {
        if self.layout == TileLayout::Hexagonal {
            return hex_flags(raw, sixths(raw) + 1);
        }
        const AFTER: [u32; 8] = [5, 4, 1, 0, 7, 6, 3, 2];
        (raw & !(FLIP_H | FLIP_V | FLIP_D)) | (AFTER[(raw >> 29) as usize] << 29)
    }

    /// The flags of a tile after it is mirrored, left to right or upside down.
    pub fn mirrored(&self, raw: u32, upside_down: bool) -> u32 {
        let raw = raw ^ if upside_down { FLIP_V } else { FLIP_H };
        if self.layout == TileLayout::Hexagonal { hex_flags(raw, 6 - sixths(raw)) } else { raw }
    }
}

fn sixths(raw: u32) -> u32 {
    u32::from(raw & FLIP_D != 0) + 2 * u32::from(raw & TURN_120 != 0)
}

/// A turn by `n` sixths. The flags reach half a turn, the rest is flipping both ways, which is half a turn too.
fn hex_flags(raw: u32, n: u32) -> u32 {
    let n = n % 6;
    let (raw, n) = if n > 3 { (raw ^ (FLIP_H | FLIP_V), n - 3) } else { (raw, n) };
    let flags = [0, FLIP_D, TURN_120, FLIP_D | TURN_120][n as usize];
    (raw & !(FLIP_D | TURN_120)) | flags
}

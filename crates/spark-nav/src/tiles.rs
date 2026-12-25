//! Storage of the grid in square tiles, and the way across many of them.
//!
//! A tile can be baked, cut and forgotten on its own. Inside a tile the places are split into connected regions; places
//! where one can step from a region into the next tile are its exits. A long way is first searched over exits, which are
//! few, and then walked out cell by cell, a few tiles at a time.

use std::collections::{BTreeMap, BinaryHeap, HashMap};
use std::sync::OnceLock;

use super::{AROUND, Fast, FastSet, Jump, NavGrid, Open, Spot, Taken};

/// Cells per side of a tile.
pub const TILE: usize = 64;
/// One exit for at most this many cells of a border.
const EXIT_CELLS: usize = 64;
/// How much the search over tiles prefers places near the goal. Above 1 it looks at far fewer tiles, and a way may be
/// longer than the shortest one by this factor at most.
const HURRY: f32 = 1.1;

/// The places of one tile.
#[derive(Clone, Debug, Default)]
pub struct Tile {
    /// Where the floors of each column start; one more entry than columns.
    first: Vec<u32>,
    heights: Vec<f32>,
    /// Places a dynamic obstacle has cut; empty while there are none.
    blocked: Vec<bool>,
    regions: OnceLock<Regions>,
    /// Per region: the steps that lead out of the tile.
    exits: OnceLock<Vec<Vec<Exit>>>,
}

#[derive(Clone, Debug)]
struct Regions {
    /// Region of every place.
    label: Vec<u32>,
    count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Exit {
    pub from: Spot,
    pub to: Spot,
}

/// One crossing of a long way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Leg {
    pub from: Spot,
    pub to: Spot,
    pub taken: Option<Taken>,
}

/// The part of a long way that is not walked out yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Rest {
    pub(super) at: Spot,
    pub(super) legs: Vec<Leg>,
    pub(super) goal: Spot,
}

impl Tile {
    pub(super) fn lift(&mut self, by: f32) {
        self.heights.iter_mut().for_each(|h| *h += by);
    }

    /// `columns` are the floors of [`TILE`]² columns row by row, lowest first.
    pub fn new(columns: impl IntoIterator<Item = Vec<f32>>) -> Self {
        let mut tile = Self { first: vec![0], ..Self::default() };
        for floors in columns {
            tile.heights.extend(floors);
            tile.first.push(tile.heights.len() as u32);
        }
        tile
    }

    fn floors(&self, column: usize) -> std::ops::Range<usize> {
        match (self.first.get(column), self.first.get(column + 1)) {
            (Some(&a), Some(&b)) => a as usize..b as usize,
            _ => 0..0,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }
}

impl NavGrid {
    /// Tiles per row and per column.
    pub(super) fn across(&self) -> (usize, usize) {
        (self.size.0.div_ceil(TILE), self.size.1.div_ceil(TILE))
    }

    fn split(&self, x: usize, z: usize) -> (usize, usize) {
        (z / TILE * self.size.0.div_ceil(TILE) + x / TILE, z % TILE * TILE + x % TILE)
    }

    pub(super) fn column(&self, x: usize, z: usize) -> &[f32] {
        let (t, c) = self.split(x, z);
        match self.tiles.get(t) {
            Some(Some(tile)) => &tile.heights[tile.floors(c)],
            _ => &[],
        }
    }

    /// Every column, row by row.
    pub(super) fn columns(&self) -> impl Iterator<Item = &[f32]> {
        let width = self.size.0;
        (0..width * self.size.1).map(move |i| self.column(i % width, i / width))
    }

    pub(super) fn is_blocked(&self, x: usize, z: usize, f: usize) -> bool {
        let (t, c) = self.split(x, z);
        let Some(Some(tile)) = self.tiles.get(t) else { return false };
        !tile.blocked.is_empty() && tile.floors(c).nth(f).is_some_and(|i| tile.blocked[i])
    }

    /// Cuts or restores a place. True when that changed something.
    pub(super) fn block(&mut self, (x, z, f): Spot, cut: bool) -> bool {
        let (t, c) = self.split(x, z);
        let Some(Some(tile)) = self.tiles.get_mut(t) else { return false };
        let Some(i) = tile.floors(c).nth(f) else { return false };
        if tile.blocked.is_empty() {
            if !cut {
                return false;
            }
            tile.blocked = vec![false; tile.heights.len()];
        }
        std::mem::replace(&mut tile.blocked[i], cut) != cut
    }

    /// Number of places to stand (carved ones are not places).
    pub fn len(&self) -> usize {
        self.tiles.iter().flatten().map(|t| t.heights.len() - t.blocked.iter().filter(|b| **b).count()).sum()
    }

    /// Number of tiles, and how many of them were baked.
    pub fn tile_count(&self) -> (usize, usize) {
        (self.tiles.len(), self.tiles.iter().flatten().count())
    }

    /// World rectangle of a tile: x and z of its corners.
    pub fn tile_rect(&self, index: usize) -> ([f32; 2], [f32; 2]) {
        let row = self.across().0.max(1);
        let at = |t: usize, min: f32, n: usize| min + (t * TILE).min(n) as f32 * self.cell;
        let (x, z) = (index % row, index / row);
        (
            [at(x, self.min.x, self.size.0), at(z, self.min.z, self.size.1)],
            [at(x + 1, self.min.x, self.size.0), at(z + 1, self.min.z, self.size.1)],
        )
    }

    /// The tiles that touch a world rectangle.
    pub fn tiles_in(&self, min: [f32; 2], max: [f32; 2]) -> Vec<usize> {
        let (row, rows) = self.across();
        if row == 0 || rows == 0 || self.cell <= 0.0 {
            return Vec::new();
        }
        let side = self.cell * TILE as f32;
        let span = |a: f32, b: f32, min: f32, n: usize| {
            let (a, b) = (((a - min) / side).floor(), ((b - min) / side).floor());
            // An interval wholly outside gives an empty range.
            (a.max(0.0) as usize)..((b.min(n as f32 - 1.0) + 1.0).max(0.0) as usize)
        };
        span(min[1], max[1], self.min.z, rows).flat_map(|z| span(min[0], max[0], self.min.x, row).map(move |x| z * row + x)).collect()
    }

    /// Puts a baked tile in its place. False: there is no such tile.
    pub fn put_tile(&mut self, index: usize, tile: Tile) -> bool {
        let Some(slot) = self.tiles.get_mut(index) else { return false };
        *slot = Some(Box::new(tile));
        self.tile_changed(index);
        true
    }

    /// Forgets what is known about the connections of a tile.
    pub(super) fn tile_changed(&mut self, index: usize) {
        let (row, rows) = self.across();
        let (x, z) = (index % row, index / row);
        if let Some(Some(tile)) = self.tiles.get_mut(index) {
            tile.regions.take();
        }
        for nz in z.saturating_sub(1)..(z + 2).min(rows) {
            for nx in x.saturating_sub(1)..(x + 2).min(row) {
                if let Some(Some(tile)) = self.tiles.get_mut(nz * row + nx) {
                    tile.exits.take();
                }
            }
        }
        self.islands.take();
    }

    /// Finds the connected regions of a tile ahead of the first search. Any number of threads may do this at once.
    pub fn label_tile(&self, index: usize) {
        self.regions(index);
    }

    /// Finds the steps out of a tile ahead of the first search, once its neighbours are labelled.
    pub fn link_tile(&self, index: usize) {
        self.exits(index);
    }

    fn tile_of(&self, s: Spot) -> usize {
        self.split(s.0, s.1).0
    }

    /// The tile and the region of a place.
    fn region(&self, s: Spot) -> (usize, u32) {
        let (t, c) = self.split(s.0, s.1);
        let Some(Some(tile)) = self.tiles.get(t) else { return (t, 0) };
        (t, self.regions(t).map_or(0, |r| r.label[tile.floors(c).start + s.2]))
    }

    /// The places of a tile with their numbers in it.
    fn places<'a>(&'a self, t: usize, tile: &'a Tile) -> impl Iterator<Item = (usize, Spot)> + 'a {
        let row = self.across().0;
        let (x0, z0) = (t % row * TILE, t / row * TILE);
        (0..tile.first.len().saturating_sub(1))
            .flat_map(move |c| tile.floors(c).enumerate().map(move |(f, i)| (i, (x0 + c % TILE, z0 + c / TILE, f))))
    }

    /// Labels every place of a tile with its connected part. A diagonal move may be allowed one way and not the other
    /// (corners are checked from the side one starts on), so parts join over a move in either direction.
    fn regions(&self, t: usize) -> Option<&Regions> {
        let tile = self.tiles.get(t)?.as_ref()?;
        Some(tile.regions.get_or_init(|| {
            let mut parent: Vec<u32> = (0..tile.heights.len() as u32).collect();
            for (i, s) in self.places(t, tile) {
                if tile.blocked.get(i).copied().unwrap_or(false) {
                    continue;
                }
                for d in AROUND {
                    if let Some(n) = self.next(s, d)
                        && self.tile_of(n) == t
                    {
                        join(&mut parent, i as u32, (tile.floors(self.split(n.0, n.1).1).start + n.2) as u32);
                    }
                }
            }
            let mut names = HashMap::new();
            let label = (0..parent.len() as u32)
                .map(|i| {
                    let r = root(&mut parent, i);
                    let next = names.len() as u32;
                    *names.entry(r).or_insert(next)
                })
                .collect();
            Regions { label, count: names.len() as u32 }
        }))
    }

    /// The steps out of every region of a tile: one per stretch of border shared with another region.
    fn exits(&self, t: usize) -> &[Vec<Exit>] {
        let Some(Some(tile)) = self.tiles.get(t) else { return &[] };
        tile.exits.get_or_init(|| {
            let count = self.regions(t).map_or(0, |r| r.count);
            let mut out = vec![Vec::new(); count as usize];
            // Steps by (region, neighbour tile, its region), straight ones apart from diagonal ones.
            let mut steps: BTreeMap<(u32, usize, u32, bool), Vec<Exit>> = BTreeMap::new();
            for (i, s) in self.places(t, tile) {
                let (x, z) = (s.0 % TILE, s.1 % TILE);
                if x > 0 && x < TILE - 1 && z > 0 && z < TILE - 1 || tile.blocked.get(i).copied().unwrap_or(false) {
                    continue;
                }
                for d in AROUND {
                    let Some(n) = self.next(s, d).filter(|n| self.tile_of(*n) != t) else { continue };
                    let (nt, nr) = self.region(n);
                    steps.entry((self.region(s).1, nt, nr, d.0 != 0 && d.1 != 0)).or_default().push(Exit { from: s, to: n });
                }
            }
            let straight: Vec<_> = steps.keys().filter(|k| !k.3).map(|k| (k.0, k.1, k.2)).collect();
            for ((r, nt, nr, diagonal), list) in steps {
                if diagonal && straight.contains(&(r, nt, nr)) {
                    continue;
                }
                // The places of a border come in order; a gap or the length limit begins a new stretch.
                let mut run: Vec<Exit> = Vec::new();
                for e in list {
                    let broken = run.last().is_some_and(|p| p.from.0.abs_diff(e.from.0) + p.from.1.abs_diff(e.from.1) > 1);
                    if broken || run.len() == EXIT_CELLS {
                        out[r as usize].push(run[run.len() / 2]);
                        run.clear();
                    }
                    run.push(e);
                }
                if !run.is_empty() {
                    out[r as usize].push(run[run.len() / 2]);
                }
            }
            out
        })
    }

    /// The connected part of the whole grid a place belongs to. Places of different parts can never reach each other.
    pub(super) fn island(&self, s: Spot) -> u32 {
        let (first, parts) = self.islands.get_or_init(|| {
            let mut first = Vec::with_capacity(self.tiles.len());
            let mut n = 0;
            for t in 0..self.tiles.len() {
                first.push(n);
                n += self.regions(t).map_or(0, |r| r.count);
            }
            let mut parent: Vec<u32> = (0..n).collect();
            for t in 0..self.tiles.len() {
                for (r, exits) in self.exits(t).iter().enumerate() {
                    for e in exits {
                        let (nt, nr) = self.region(e.to);
                        join(&mut parent, first[t] + r as u32, first[nt] + nr);
                    }
                }
            }
            let parts = (0..n).map(|i| root(&mut parent, i)).collect();
            (first, parts)
        });
        let (t, r) = self.region(s);
        parts[(first[t] + r) as usize]
    }

    /// The crossings of the shortest way from `a` to `b`, measured from exit to exit.
    pub(super) fn legs(&self, a: Spot, b: Spot, jumps: &[Jump]) -> Option<Vec<Leg>> {
        if jumps.is_empty() && self.island(a) != self.island(b) {
            return None;
        }
        let goal = self.at(b);
        let target = self.region(b);
        let least = self.cheapest(jumps);
        let mut gates: HashMap<(usize, u32), Vec<&Jump>> = HashMap::new();
        for j in jumps {
            gates.entry(self.region(j.a)).or_default().push(j);
            if j.both {
                gates.entry(self.region(j.b)).or_default().push(j);
            }
        }
        let walk = |p: Spot, q: Spot| {
            let (p, q) = (self.at(p), self.at(q));
            p.distance(q) * if self.areas.is_empty() { 1.0 } else { self.cost((p + q) * 0.5).max(least) }
        };
        // A node is the place a region was entered at.
        let mut cost: Fast<Spot, f32> = Fast::from_iter([(a, 0.0)]);
        let mut came: Fast<Spot, (Spot, Leg)> = Fast::default();
        let mut open = BinaryHeap::from([Open(0.0, a)]);
        let mut closed = FastSet::default();
        let mut best: Option<(f32, Spot)> = None;
        while let Some(Open(f, s)) = open.pop() {
            if best.is_some_and(|(c, _)| f >= c) {
                break;
            }
            if !closed.insert(s) {
                continue;
            }
            let base = cost[&s];
            let here = self.region(s);
            if here == target {
                let c = base + walk(s, b);
                if best.is_none_or(|(old, _)| c < old) {
                    best = Some((c, s));
                }
            }
            let mut relax = |leg: Leg, c: f32| {
                if cost.get(&leg.to).is_none_or(|old| c < *old) {
                    cost.insert(leg.to, c);
                    came.insert(leg.to, (s, leg));
                    open.push(Open(c + self.at(leg.to).distance(goal) * least * HURRY, leg.to));
                }
            };
            for e in self.exits(here.0).get(here.1 as usize).into_iter().flatten() {
                relax(Leg { from: e.from, to: e.to, taken: None }, base + walk(s, e.from) + walk(e.from, e.to));
            }
            for j in gates.get(&here).into_iter().flatten() {
                for (from, to, entry, exit) in [(j.a, j.b, j.from, j.to), (j.b, j.a, j.to, j.from)] {
                    if self.region(from) == here && (j.both || from == j.a) {
                        let c = base + walk(s, from) + entry.distance(exit) * j.cost;
                        relax(Leg { from, to, taken: Some(Taken { id: j.id, entry, exit }) }, c);
                    }
                }
            }
        }
        let mut at = best?.1;
        let mut legs = Vec::new();
        while at != a {
            let (before, leg) = *came.get(&at)?;
            legs.push(leg);
            at = before;
        }
        legs.reverse();
        Some(legs)
    }

    /// Cells of a tile with `margin` tiles around it.
    pub(super) fn window(&self, s: Spot, margin: usize) -> [usize; 4] {
        let low = |v: usize| (v / TILE).saturating_sub(margin) * TILE;
        let high = |v: usize| (v / TILE + margin + 1) * TILE;
        [low(s.0), low(s.1), high(s.0), high(s.1)]
    }
}

fn root(parent: &mut [u32], mut i: u32) -> u32 {
    while parent[i as usize] != i {
        parent[i as usize] = parent[parent[i as usize] as usize];
        i = parent[i as usize];
    }
    i
}

fn join(parent: &mut [u32], a: u32, b: u32) {
    let (a, b) = (root(parent, a), root(parent, b));
    if a != b {
        parent[a.max(b) as usize] = a.min(b);
    }
}

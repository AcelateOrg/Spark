//! Which piece stands in which cell. Chunks of 16 x 16 x 16 cells share their memory with copies of the grid until one of
//! them changes, so keeping an older state for undo costs next to nothing.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use spark_reflect::{FieldType, ReflectError, ReflectField, Value};

use super::turns;
use crate::glam::IVec3;

pub type Cell = IVec3;

/// Cells along a side of a chunk.
pub const SIDE: i32 = 16;
/// Cells of a chunk.
pub const VOLUME: usize = (SIDE * SIDE * SIDE) as usize;
/// Cells reach this far from the origin along every axis.
pub const REACH: i32 = 500_000;
/// Chunks a grid can have: 67 million cells.
pub const MAX_CHUNKS: usize = 16_384;
/// Names of pieces a grid can use.
pub const MAX_NAMES: usize = 2047;

/// A piece in a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Block {
    /// Its place among [`BlockGrid::names`].
    pub piece: u16,
    /// One of the 24 [`turns`].
    pub turn: u8,
}

/// 0 is an empty cell; otherwise the piece plus one and five bits of turn.
type Code = u16;

fn pack(b: Block) -> Code {
    (b.piece + 1) << 5 | u16::from(b.turn % turns::COUNT)
}

fn unpack(c: Code) -> Option<Block> {
    (c != 0).then(|| Block { piece: (c >> 5) - 1, turn: (c & 31) as u8 })
}

/// 4096 cells. They follow each other along X, then Z, then Y.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    codes: Box<[Code]>,
    filled: usize,
}

impl Chunk {
    fn new() -> Self {
        Self { codes: vec![0; VOLUME].into_boxed_slice(), filled: 0 }
    }

    pub fn len(&self) -> usize {
        self.filled
    }

    pub fn is_empty(&self) -> bool {
        self.filled == 0
    }

    /// The block at a place inside the chunk, every part 0..16.
    pub fn at(&self, local: Cell) -> Option<Block> {
        unpack(self.codes[slot(local)])
    }

    /// Filled cells by their place inside the chunk.
    pub fn iter(&self) -> impl Iterator<Item = (Cell, Block)> + '_ {
        self.codes.iter().enumerate().filter_map(|(i, &c)| Some((place(i), unpack(c)?)))
    }

    fn put(&mut self, i: usize, code: Code) -> bool {
        let old = std::mem::replace(&mut self.codes[i], code);
        self.filled = self.filled + usize::from(code != 0) - usize::from(old != 0);
        old != code
    }
}

fn slot(local: Cell) -> usize {
    ((local.y * SIDE + local.z) * SIDE + local.x) as usize
}

fn place(i: usize) -> Cell {
    let i = i as i32;
    Cell::new(i % SIDE, i / (SIDE * SIDE), i / SIDE % SIDE)
}

/// The chunk of a cell and its place there.
pub fn split(cell: Cell) -> (Cell, Cell) {
    let side = Cell::splat(SIDE);
    let chunk = cell.div_euclid(side);
    (chunk, cell - chunk * SIDE)
}

/// Order of the chunks: deterministic, bottom up.
pub(crate) type Key = [i32; 3];

pub(crate) fn key(chunk: Cell) -> Key {
    [chunk.y, chunk.z, chunk.x]
}

pub(crate) fn unkey([y, z, x]: Key) -> Cell {
    Cell::new(x, y, z)
}

/// Every filled cell of a level.
#[derive(Clone, Debug, Default)]
pub struct BlockGrid {
    names: Arc<Vec<String>>,
    chunks: BTreeMap<Key, Arc<Chunk>>,
    count: usize,
    /// Another number after every change; copies share it.
    stamp: u64,
}

static STAMP: AtomicU64 = AtomicU64::new(1);

impl BlockGrid {
    /// Changes with every edit. Equal stamps mean equal cells.
    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    fn touch(&mut self) {
        self.stamp = STAMP.fetch_add(1, Ordering::Relaxed);
    }

    /// Filled cells.
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Pieces the grid has a number for, also when no cell uses them any more.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn name(&self, piece: u16) -> &str {
        self.names.get(usize::from(piece)).map_or("", String::as_str)
    }

    /// The number of a piece, given to it when it has none.
    pub fn piece(&mut self, name: &str) -> Result<u16, String> {
        if let Some(i) = self.names.iter().position(|n| n == name) {
            return Ok(i as u16);
        }
        check_name(name)?;
        if self.names.len() >= MAX_NAMES {
            return Err(format!("a level can use at most {MAX_NAMES} different pieces"));
        }
        Arc::make_mut(&mut self.names).push(name.into());
        Ok(self.names.len() as u16 - 1)
    }

    pub fn get(&self, cell: Cell) -> Option<Block> {
        let (chunk, local) = split(cell);
        self.chunks.get(&key(chunk))?.at(local)
    }

    /// Puts a block into a cell or empties it. Returns whether something changed.
    pub fn set(&mut self, cell: Cell, block: Option<Block>) -> Result<bool, String> {
        in_reach(cell)?;
        if block.is_some_and(|b| usize::from(b.piece) >= self.names.len()) {
            return Err("this grid has no such piece".into());
        }
        let changed = self.put(cell, block.map_or(0, pack))?;
        if changed {
            self.touch();
        }
        Ok(changed)
    }

    fn put(&mut self, cell: Cell, code: Code) -> Result<bool, String> {
        let (chunk, local) = split(cell);
        let (key, i) = (key(chunk), slot(local));
        match self.chunks.get(&key) {
            Some(c) if c.codes[i] == code => return Ok(false),
            None if code == 0 => return Ok(false),
            None if self.chunks.len() >= MAX_CHUNKS => return Err(too_many()),
            _ => {}
        }
        let entry = self.chunks.entry(key).or_insert_with(|| Arc::new(Chunk::new()));
        let chunk = Arc::make_mut(entry);
        let before = chunk.filled;
        chunk.put(i, code);
        self.count = self.count + chunk.filled - before;
        if chunk.is_empty() {
            self.chunks.remove(&key);
        }
        Ok(true)
    }

    /// Fills or empties a box; both corners belong to it. Returns the number of cells that changed.
    pub fn fill(&mut self, a: Cell, b: Cell, block: Option<Block>) -> Result<usize, String> {
        let (min, max) = (a.min(b), a.max(b));
        in_reach(min)?;
        in_reach(max)?;
        if block.is_some_and(|b| usize::from(b.piece) >= self.names.len()) {
            return Err("this grid has no such piece".into());
        }
        let (lo, hi) = (split(min).0, split(max).0);
        let keys: Vec<Key> = if block.is_none() {
            let inside = |k: &&Key| {
                let c = unkey(**k);
                c.cmpge(lo).all() && c.cmple(hi).all()
            };
            self.chunks.keys().filter(inside).copied().collect()
        } else {
            let span = (hi - lo + 1).as_i64vec3();
            if span.x * span.y * span.z > MAX_CHUNKS as i64 {
                return Err(too_many());
            }
            let all = (lo.y..=hi.y).flat_map(|y| (lo.z..=hi.z).flat_map(move |z| (lo.x..=hi.x).map(move |x| [y, z, x])));
            let all: Vec<Key> = all.collect();
            if self.chunks.len() + all.iter().filter(|k| !self.chunks.contains_key(*k)).count() > MAX_CHUNKS {
                return Err(too_many());
            }
            all
        };
        let code = block.map_or(0, pack);
        let mut changed = 0;
        for key in keys {
            let origin = unkey(key) * SIDE;
            let (from, to) = ((min - origin).max(Cell::ZERO), (max - origin).min(Cell::splat(SIDE - 1)));
            let entry = self.chunks.entry(key).or_insert_with(|| Arc::new(Chunk::new()));
            let slots =
                (from.y..=to.y).flat_map(|y| (from.z..=to.z).flat_map(move |z| (from.x..=to.x).map(move |x| slot(Cell::new(x, y, z)))));
            if slots.clone().all(|i| entry.codes[i] == code) {
                continue;
            }
            let chunk = Arc::make_mut(entry);
            let before = chunk.filled;
            changed += slots.filter(|&i| chunk.put(i, code)).count();
            self.count = self.count + chunk.filled - before;
            if chunk.is_empty() {
                self.chunks.remove(&key);
            }
        }
        if changed > 0 {
            self.touch();
        }
        Ok(changed)
    }

    /// Puts `new` wherever the piece `old` stands, turned like it. Returns the number of cells.
    pub fn replace(&mut self, old: u16, new: Option<u16>) -> usize {
        if new.is_some_and(|n| usize::from(n) >= self.names.len()) || new == Some(old) {
            return 0;
        }
        let mut changed = 0;
        for chunk in self.chunks.values_mut() {
            if !chunk.iter().any(|(_, b)| b.piece == old) {
                continue;
            }
            let chunk = Arc::make_mut(chunk);
            for i in 0..VOLUME {
                if let Some(b) = unpack(chunk.codes[i]).filter(|b| b.piece == old) {
                    chunk.put(i, new.map_or(0, |piece| pack(Block { piece, ..b })));
                    changed += 1;
                }
            }
        }
        if new.is_none() {
            self.count -= changed;
            self.chunks.retain(|_, c| !c.is_empty());
        }
        if changed > 0 {
            self.touch();
        }
        changed
    }

    pub fn clear(&mut self) {
        if self.count > 0 {
            self.chunks.clear();
            self.count = 0;
            self.touch();
        }
    }

    /// Filled cells, chunk by chunk from the bottom up.
    pub fn iter(&self) -> impl Iterator<Item = (Cell, Block)> + '_ {
        self.chunks.iter().flat_map(|(k, c)| {
            let origin = unkey(*k) * SIDE;
            c.iter().map(move |(at, b)| (origin + at, b))
        })
    }

    pub(crate) fn chunks(&self) -> &BTreeMap<Key, Arc<Chunk>> {
        &self.chunks
    }

    /// Lowest and highest filled cell.
    pub fn bounds(&self) -> Option<(Cell, Cell)> {
        let (first, last) = (self.chunks.keys().next()?, self.chunks.keys().next_back()?);
        let mut out = (unkey(*first) * SIDE + SIDE, unkey(*last) * SIDE);
        for (k, c) in &self.chunks {
            let origin = unkey(*k) * SIDE;
            // A chunk inside of what is known already cannot widen it.
            if out.0.cmple(origin).all() && out.1.cmpge(origin + SIDE - 1).all() {
                continue;
            }
            for (at, _) in c.iter() {
                out = (out.0.min(origin + at), out.1.max(origin + at));
            }
        }
        Some(out)
    }

    /// The grid as lines of text: first the names of the pieces, then a line per chunk with its place and its cells in
    /// order, `piece:turn*count` or `_*count` for empty ones.
    pub fn encode(&self) -> Vec<String> {
        if self.count == 0 {
            return Vec::new();
        }
        let mut used = vec![false; self.names.len()];
        for c in self.chunks.values() {
            for (_, b) in c.iter() {
                used[usize::from(b.piece)] = true;
            }
        }
        let mut numbers = vec![0; self.names.len()];
        let mut names = Vec::new();
        for (i, name) in self.names.iter().enumerate().filter(|(i, _)| used[*i]) {
            numbers[i] = names.len();
            names.push(name.as_str());
        }
        let mut lines = vec![names.join(", ")];
        for (key, chunk) in &self.chunks {
            use std::fmt::Write;
            let at = unkey(*key);
            let mut line = format!("{},{},{}", at.x, at.y, at.z);
            let last = chunk.codes.iter().rposition(|c| *c != 0).map_or(0, |i| i + 1);
            for run in chunk.codes[..last].chunk_by(|a, b| a == b) {
                let _ = match unpack(run[0]) {
                    None => write!(line, " _"),
                    Some(b) if b.turn == 0 => write!(line, " {}", numbers[usize::from(b.piece)]),
                    Some(b) => write!(line, " {}:{}", numbers[usize::from(b.piece)], b.turn),
                };
                if run.len() > 1 {
                    let _ = write!(line, "*{}", run.len());
                }
            }
            lines.push(line);
        }
        lines
    }

    pub fn decode<S: AsRef<str>>(lines: &[S]) -> Result<Self, String> {
        let mut grid = Self::default();
        let Some((names, chunks)) = lines.split_first() else { return Ok(grid) };
        for name in names.as_ref().split(',').map(str::trim) {
            let count = grid.names.len();
            if usize::from(grid.piece(name)?) != count {
                return Err(format!("the piece '{name}' is listed twice"));
            }
        }
        if chunks.len() > MAX_CHUNKS {
            return Err(too_many());
        }
        for (n, line) in chunks.iter().enumerate() {
            let (key, chunk) = read_chunk(line.as_ref(), grid.names.len()).map_err(|e| format!("chunk {}: {e}", n + 1))?;
            grid.count += chunk.filled;
            if !chunk.is_empty() && grid.chunks.insert(key, Arc::new(chunk)).is_some() {
                return Err(format!("chunk {}: its place is taken already", n + 1));
            }
        }
        grid.touch();
        Ok(grid)
    }
}

fn read_chunk(line: &str, names: usize) -> Result<(Key, Chunk), String> {
    let mut words = line.split_ascii_whitespace();
    let place = words.next().unwrap_or_default();
    let parts: Vec<i32> = place.split(',').map(str::parse).collect::<Result<_, _>>().map_err(|_| format!("'{place}' is not a place"))?;
    let &[x, y, z] = &parts[..] else { return Err(format!("'{place}' is not a place")) };
    let at = Cell::new(x, y, z);
    let far = REACH / SIDE;
    if at.cmplt(Cell::splat(-far)).any() || at.cmpge(Cell::splat(far)).any() {
        return Err(format!("'{place}' is too far away"));
    }
    let mut chunk = Chunk::new();
    let mut next = 0;
    for word in words {
        let bad = || format!("'{word}' is not a run of cells");
        let (what, count) = match word.split_once('*') {
            Some((what, count)) => (what, count.parse::<usize>().map_err(|_| bad())?),
            None => (word, 1),
        };
        if count == 0 || count > VOLUME - next {
            return Err(format!("more than {VOLUME} cells"));
        }
        if what != "_" {
            let (piece, turn) = what.split_once(':').unwrap_or((what, "0"));
            let (piece, turn): (usize, u8) = (piece.parse().map_err(|_| bad())?, turn.parse().map_err(|_| bad())?);
            if piece >= names || turn >= turns::COUNT {
                return Err(bad());
            }
            chunk.codes[next..next + count].fill(pack(Block { piece: piece as u16, turn }));
            chunk.filled += count;
        }
        next += count;
    }
    Ok((key(at), chunk))
}

pub(crate) fn check_name(name: &str) -> Result<(), String> {
    let good = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ' ' | '/');
    if name.is_empty() || name.len() > 64 || name.trim() != name || !name.chars().all(good) {
        return Err(format!("'{name}' is no name for a piece: 1 to 64 letters, digits, spaces and _ - . / are"));
    }
    Ok(())
}

fn in_reach(cell: Cell) -> Result<(), String> {
    if cell.cmpge(Cell::splat(-REACH)).all() && cell.cmplt(Cell::splat(REACH)).all() {
        return Ok(());
    }
    Err(format!("the cell {}, {}, {} is too far away (up to {REACH})", cell.x, cell.y, cell.z))
}

fn too_many() -> String {
    format!("a level has at most {MAX_CHUNKS} chunks of {SIDE} x {SIDE} x {SIDE} cells")
}

impl PartialEq for BlockGrid {
    fn eq(&self, other: &Self) -> bool {
        if self.stamp == other.stamp {
            return true;
        }
        if self.count != other.count || self.chunks.len() != other.chunks.len() {
            return false;
        }
        if self.names == other.names {
            return self.chunks.iter().zip(&other.chunks).all(|((a, x), (b, y))| a == b && (Arc::ptr_eq(x, y) || x == y));
        }
        // The same pieces may have other numbers.
        self.iter().zip(other.iter()).all(|((a, x), (b, y))| a == b && x.turn == y.turn && self.name(x.piece) == other.name(y.piece))
    }
}

impl ReflectField for BlockGrid {
    const FIELD_TYPE: FieldType = FieldType::List(&FieldType::Str);

    fn to_val(&self) -> Value {
        Value::List(self.encode().into_iter().map(Value::Str).collect())
    }

    fn from_val(v: &Value) -> Result<Self, ReflectError> {
        let lines = <Vec<String> as ReflectField>::from_val(v)?;
        Self::decode(&lines).map_err(|reason| ReflectError::Invalid { path: String::new(), reason })
    }
}

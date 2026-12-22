#![forbid(unsafe_code)]

//! Navigation: layered grids, polygon meshes and agents that follow routes on either surface.
//!
//! The grid has several floors: every column keeps all heights an agent can stand at. It is made by casting rays and
//! testing the agent's capsule, so it needs a physics backend and bodies; bake it again when the level changes.

use std::cell::OnceCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

use glam::Vec3;

use spark_types::ObjectId;
use spark_types::QueryOptions;

pub mod mesh;
pub use mesh::{NavArea, NavLink, NavMesh, NavPolygon, bake_mesh_with};

/// Largest grid (cells in one floor).
pub const MAX_CELLS: usize = 1_000_000;

/// Height above a floor that a carving obstacle has to reach into to cut it: a body stands through
/// this much of a column, so a beam higher than an agent does not cut the floor under it (m).
const CARVE_HEADROOM: f32 = 2.0;

/// Most runtime links one world can hold: a script that adds links every frame cannot grow the list
/// without end (the same cap as the authored links of a mesh bake).
const MAX_RUNTIME_LINKS: usize = 4_096;

/// Seconds ahead that local avoidance looks for contacts: enough to turn, short enough to keep the
/// agents on their routes.
pub const AVOID_HORIZON: f32 = 0.7;

/// Headings tried around the wanted one (radians); a fan is deterministic and needs no solver.
pub const AVOID_ANGLES: [f32; 13] = [0.0, 0.5, -0.5, 1.0, -1.0, 1.5, -1.5, 2.0, -2.0, 2.5, -2.5, 3.0, -3.0];

/// Speed fractions of the wanted speed tried for every heading: full tilt down to a stop.
pub const AVOID_SPEEDS: [f32; 5] = [1.0, 0.75, 0.5, 0.25, 0.0];

/// Contacts closer than this in Y belong to the same floor for avoidance (m).
pub const AVOID_FLOOR: f32 = 2.0;

/// A link traversal waiting for the script host: which agent crossed which runtime link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Traversal {
    pub agent: ObjectId,
    /// Handle returned by [`Nav::link`].
    pub link: u32,
}

/// One step of an agent's route.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    /// Walk the ground to the next corner.
    #[default]
    Walk,
    /// Travel straight to the next corner without a ground snap (an authored link). The handle names
    /// the runtime link when it has one; links baked with `bake_mesh` carry none.
    Link(Option<u32>),
}

impl Step {
    pub fn is_link(self) -> bool {
        matches!(self, Step::Link(_))
    }
}

/// What to bake.
#[derive(Clone, Debug, PartialEq)]
pub struct NavSpec {
    pub min: Vec3,
    pub max: Vec3,
    /// Size of a cell (m).
    pub cell: f32,
    pub radius: f32,
    pub height: f32,
    /// Highest step up or down between neighbours (m).
    pub step: f32,
    /// Steepest ground (radians).
    pub slope: f32,
    /// What counts as the level.
    pub query: QueryOptions,
}

impl Default for NavSpec {
    fn default() -> Self {
        Self {
            min: Vec3::splat(-20.0),
            max: Vec3::splat(20.0),
            cell: 0.5,
            radius: 0.3,
            height: 1.8,
            step: 0.4,
            slope: 50f32.to_radians(),
            query: QueryOptions::default(),
        }
    }
}

/// The walkable places of a level.
#[derive(Clone, Debug, Default)]
pub struct NavGrid {
    min: Vec3,
    cell: f32,
    step: f32,
    size: (usize, usize),
    /// Heights of every column, lowest first.
    columns: Vec<Vec<f32>>,
    /// Parallel to `columns`: a place a dynamic obstacle carved out (see [`Nav::obstacle`]).
    blocked: Vec<Vec<bool>>,
    /// Painted volumes and their distance multipliers (see [`Nav::mark`]); later volumes win.
    areas: Vec<NavArea>,
    /// The connected part ("island") of every place, same shape as `columns`; made on the first path search. A target on
    /// another island is refused at once instead of searching the whole island of the start. Dropped when a carve
    /// changes which places touch.
    islands: OnceCell<Vec<Vec<u32>>>,
}

/// A place: column x, z and floor.
type Spot = (usize, usize, usize);

#[derive(PartialEq)]
struct Open(f32, Spot);
impl Eq for Open {}
impl PartialOrd for Open {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Open {
    fn cmp(&self, o: &Self) -> Ordering {
        // The smallest cost first; the spot makes the order the same in every run.
        o.0.total_cmp(&self.0).then_with(|| o.1.cmp(&self.1))
    }
}

const AROUND: [(i32, i32); 8] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)];

/// A runtime link as seen by the grid search: endpoint places and authored points.
#[derive(Clone, Copy)]
struct Jump {
    id: u32,
    a: Spot,
    b: Spot,
    from: Vec3,
    to: Vec3,
    cost: f32,
    both: bool,
}

/// A link the route takes into one place.
#[derive(Clone, Copy)]
struct Taken {
    id: u32,
    entry: Vec3,
    exit: Vec3,
}

impl NavGrid {
    /// Builds a grid directly from column floor heights (used by tests and custom bakers).
    pub fn from_columns(min: Vec3, cell: f32, step: f32, size: (usize, usize), columns: Vec<Vec<f32>>) -> Self {
        Self { min, cell, step, size, columns, blocked: Vec::new(), areas: Vec::new(), islands: Default::default() }
    }

    /// Number of places to stand (carved ones are not places).
    pub fn len(&self) -> usize {
        let width = self.size.0;
        self.columns
            .iter()
            .enumerate()
            .map(|(i, c)| c.iter().enumerate().filter(|(f, _)| !self.is_blocked(i % width, i / width, *f)).count())
            .sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn column(&self, x: usize, z: usize) -> &[f32] {
        &self.columns[z * self.size.0 + x]
    }

    fn at(&self, s: Spot) -> Vec3 {
        let y = self.column(s.0, s.1)[s.2];
        Vec3::new(self.min.x + (s.0 as f32 + 0.5) * self.cell, y, self.min.z + (s.1 as f32 + 0.5) * self.cell)
    }

    fn is_blocked(&self, x: usize, z: usize, f: usize) -> bool {
        self.blocked.get(z * self.size.0 + x).and_then(|b| b.get(f)).copied().unwrap_or(false)
    }

    /// The distance multiplier of a place: the last painted volume that contains it wins.
    pub fn cost(&self, at: Vec3) -> f32 {
        self.areas.iter().rfind(|a| at.cmpge(a.min).all() && at.cmple(a.max).all()).map_or(1.0, |a| a.cost)
    }

    /// The neighbour in a direction, if one can walk there.
    pub fn next(&self, s: Spot, d: (i32, i32)) -> Option<Spot> {
        let x = s.0.checked_add_signed(d.0 as isize).filter(|x| *x < self.size.0)?;
        let z = s.1.checked_add_signed(d.1 as isize).filter(|z| *z < self.size.1)?;
        let y = self.column(s.0, s.1)[s.2];
        let floor = self.column(x, z).iter().enumerate().position(|(f, h)| (h - y).abs() <= self.step && !self.is_blocked(x, z, f))?;
        // No cutting of corners.
        if d.0 != 0 && d.1 != 0 {
            self.next(s, (d.0, 0))?;
            self.next(s, (0, d.1))?;
        }
        Some((x, z, floor))
    }

    /// The place nearest to a point (within `reach` meters).
    fn spot(&self, p: Vec3, reach: f32) -> Option<Spot> {
        if self.cell <= 0.0 {
            return None;
        }
        let c = ((p.x - self.min.x) / self.cell, (p.z - self.min.z) / self.cell);
        let r = (reach / self.cell).ceil();
        let range =
            |c: f32, n: usize| ((c - r).floor().max(0.0) as usize)..=((c + r).floor().clamp(-1.0, n as f32 - 1.0) as i64).max(0) as usize;
        let mut best: Option<(f32, Spot)> = None;
        for z in range(c.1, self.size.1) {
            for x in range(c.0, self.size.0) {
                if x >= self.size.0 || z >= self.size.1 {
                    continue;
                }
                for f in 0..self.column(x, z).len() {
                    if self.is_blocked(x, z, f) {
                        continue;
                    }
                    let d = self.at((x, z, f)).distance(p);
                    if d <= reach + self.cell && best.is_none_or(|b| d < b.0) {
                        best = Some((d, (x, z, f)));
                    }
                }
            }
        }
        best.map(|b| b.1)
    }

    /// The walkable point nearest to `p`.
    pub fn nearest(&self, p: Vec3, reach: f32) -> Option<Vec3> {
        self.spot(p, reach).map(|s| self.at(s))
    }

    /// A walk from `from` to `to` (without the start). `None`: there is none. Ends as near as possible to `to`
    /// on the grid when `to` itself is walkable within two meters.
    pub fn path(&self, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
        let (a, b) = (self.spot(from, 2.0)?, self.spot(to, 2.0)?);
        if self.island(a) != self.island(b) {
            return None;
        }
        let goal = self.at(b);
        let (spots, taken) = self.search(a, b, goal, &[])?;
        Some(self.corners(&spots, &taken, goal, to))
    }

    /// A walk that may use runtime links, for example to cross a gap or a ladder between two islands.
    /// Returns the corners and, per corner, whether it is entered over a link and with which handle.
    pub fn path_with_links(&self, from: Vec3, to: Vec3, links: &[(u32, NavLink)]) -> Option<(Vec<Vec3>, Vec<Step>)> {
        let (a, b) = (self.spot(from, 2.0)?, self.spot(to, 2.0)?);
        let jumps: Vec<Jump> = links
            .iter()
            .filter_map(|&(id, link)| {
                let (x, y) = (self.spot(link.from, 2.0)?, self.spot(link.to, 2.0)?);
                (x != y).then_some(Jump { id, a: x, b: y, from: link.from, to: link.to, cost: link.cost, both: link.bidirectional })
            })
            .collect();
        if jumps.is_empty() {
            return self.path(from, to).map(|path| {
                let steps = vec![Step::Walk; path.len()];
                (path, steps)
            });
        }
        let goal = self.at(b);
        let (spots, taken) = self.search(a, b, goal, &jumps)?;
        let mut points: Vec<Vec3> = Vec::new();
        let mut steps: Vec<Step> = Vec::new();
        for i in self.kept(&spots, &taken).into_iter().skip(1) {
            match taken[i] {
                Some(jump) => {
                    // Walk to the authored start, then travel the link as one exact 3D segment.
                    if points.last() != Some(&jump.entry) {
                        points.push(jump.entry);
                        steps.push(Step::Walk);
                    }
                    points.push(jump.exit);
                    steps.push(Step::Link(Some(jump.id)));
                }
                None => {
                    points.push(self.at(spots[i]));
                    steps.push(Step::Walk);
                }
            }
        }
        // The very point, if it lies in the last cell and no link ends there.
        let close = (to.x - goal.x).abs().max((to.z - goal.z).abs()) <= self.cell * 0.5;
        if close && (points.is_empty() || steps.last() == Some(&Step::Walk)) {
            if !points.is_empty() {
                points.pop();
            }
            points.push(Vec3::new(to.x, goal.y, to.z));
            if steps.last() != Some(&Step::Walk) {
                steps.push(Step::Walk);
            }
        }
        Some((points, steps))
    }

    /// A* over the places; link endpoints become extra edges. Returns the places along the route and,
    /// for each of them, the link (handle, authored start and exit point) it was entered over.
    fn search(&self, a: Spot, b: Spot, goal: Vec3, jumps: &[Jump]) -> Option<(Vec<Spot>, Vec<Option<Taken>>)> {
        // Cheap refusal first: a jump may join two islands, so only islands decide when there are none.
        if jumps.is_empty() && a != b && self.island(a) != self.island(b) {
            return None;
        }
        // The cheapest metre anywhere, so the heuristic never overestimates: plain ground costs 1, a painted volume or a
        // link may cost less. A link is measured between its two places, which can be further apart than its ends.
        let min_cost = jumps
            .iter()
            .map(|j| (j.from.distance(j.to) * j.cost) / self.at(j.a).distance(self.at(j.b)).max(f32::MIN_POSITIVE))
            .chain(self.areas.iter().map(|a| a.cost))
            .fold(1.0, f32::min);
        let mut cost: HashMap<Spot, f32> = HashMap::from([(a, 0.0)]);
        let mut came: HashMap<Spot, (Spot, Option<Taken>)> = HashMap::new();
        let mut open = BinaryHeap::from([Open(0.0, a)]);
        let mut closed = std::collections::HashSet::new();
        while let Some(Open(f, s)) = open.pop() {
            if s == b {
                break;
            }
            if !closed.insert(s) {
                continue;
            }
            let base = cost[&s];
            if f > base + self.at(s).distance(goal) * min_cost {
                continue;
            }
            let mut relax = |n: Spot, c: f32, jump: Option<Taken>| {
                if cost.get(&n).is_none_or(|old| c < *old) {
                    cost.insert(n, c);
                    came.insert(n, (s, jump));
                    open.push(Open(c + self.at(n).distance(goal) * min_cost, n));
                }
            };
            for d in AROUND {
                let Some(n) = self.next(s, d) else { continue };
                relax(n, base + self.at(s).distance(self.at(n)) * self.cost(self.at(n)), None);
            }
            // A link can be entered from its own endpoint place only: the walk to it is a normal path.
            for jump in jumps {
                let (target, entry, exit) = if jump.a == s {
                    (jump.b, jump.from, jump.to)
                } else if jump.both && jump.b == s {
                    (jump.a, jump.to, jump.from)
                } else {
                    continue;
                };
                let length = entry.distance(exit);
                relax(target, base + length * jump.cost, Some(Taken { id: jump.id, entry, exit }));
            }
        }
        if a != b && !came.contains_key(&b) {
            return None;
        }
        let mut chain = vec![b];
        while *chain.last()? != a {
            chain.push(came.get(chain.last()?)?.0);
        }
        chain.reverse();
        let mut taken = vec![None];
        for pair in chain.windows(2) {
            taken.push(came.get(&pair[1]).and_then(|(_, jump)| *jump));
        }
        Some((chain, taken))
    }

    /// The places that survive corner smoothing. The ends of a link are always kept so the straight
    /// 3D segment is not smoothed away.
    fn kept(&self, spots: &[Spot], taken: &[Option<Taken>]) -> Vec<usize> {
        let mut keep = vec![0];
        let mut last = 0;
        for i in 1..spots.len() {
            let boundary = taken[i].is_some() || taken.get(i + 1).is_some_and(Option::is_some) || i + 1 == spots.len();
            if boundary || !self.straight(spots[last], spots[i + 1]) {
                keep.push(i);
                last = i;
            }
        }
        keep
    }

    /// The places along a route as corner points; without links this is [`NavGrid::path`].
    fn corners(&self, spots: &[Spot], taken: &[Option<Taken>], goal: Vec3, to: Vec3) -> Vec<Vec3> {
        let mut out: Vec<Vec3> = self.kept(spots, taken).into_iter().skip(1).map(|i| self.at(spots[i])).collect();
        // The very point, if it lies in the last cell.
        if (to.x - goal.x).abs().max((to.z - goal.z).abs()) <= self.cell * 0.5 {
            out.pop();
            out.push(Vec3::new(to.x, goal.y, to.z));
        }
        out
    }

    fn island(&self, s: Spot) -> u32 {
        let islands = self.islands.get_or_init(|| self.find_islands());
        islands[s.1 * self.size.0 + s.0][s.2]
    }

    /// Labels every place with its connected part. A diagonal move may be allowed one way and not the other (corners are
    /// checked from the side one starts on), so parts join over a move in either direction: places with different
    /// labels can never reach each other, which is all `path` needs.
    fn find_islands(&self) -> Vec<Vec<u32>> {
        // Union-find over every place, numbered column by column.
        let mut first = Vec::with_capacity(self.columns.len() + 1);
        let mut n = 0u32;
        for c in &self.columns {
            first.push(n);
            n += c.len() as u32;
        }
        let index = |s: Spot| first[s.1 * self.size.0 + s.0] + s.2 as u32;
        let mut parent: Vec<u32> = (0..n).collect();
        fn root(parent: &mut [u32], mut i: u32) -> u32 {
            while parent[i as usize] != i {
                parent[i as usize] = parent[parent[i as usize] as usize];
                i = parent[i as usize];
            }
            i
        }
        for z in 0..self.size.1 {
            for x in 0..self.size.0 {
                for f in 0..self.column(x, z).len() {
                    if self.is_blocked(x, z, f) {
                        continue;
                    }
                    let s = (x, z, f);
                    for d in AROUND {
                        if let Some(m) = self.next(s, d) {
                            let (a, b) = (root(&mut parent, index(s)), root(&mut parent, index(m)));
                            if a != b {
                                parent[a.max(b) as usize] = a.min(b);
                            }
                        }
                    }
                }
            }
        }
        self.columns.iter().enumerate().map(|(ci, c)| (0..c.len()).map(|f| root(&mut parent, first[ci] + f as u32)).collect()).collect()
    }

    /// Paints a volume: places inside it cost `area.cost` times the walked distance.
    pub fn paint(&mut self, area: NavArea) {
        self.areas.push(area);
    }

    /// Reprices every painted volume with this name (the price is used by later [`NavGrid::paint`] calls too).
    /// Returns true when at least one volume carries the name.
    pub fn price(&mut self, name: &str, cost: f32) -> bool {
        let mut hit = false;
        for area in &mut self.areas {
            if area.name == name {
                area.cost = cost;
                hit = true;
            }
        }
        hit
    }

    /// Cuts (or restores) the places covered by the carving obstacles. Only the columns in `dirty` are
    /// recomputed: callers pass the union of the volumes that were added and removed.
    pub fn apply_carves(&mut self, carves: &[(Vec3, Vec3)], dirty: (Vec3, Vec3)) -> bool {
        if self.cell <= 0.0 || self.size.0 == 0 || self.size.1 == 0 || !dirty.0.is_finite() || !dirty.1.is_finite() {
            return false;
        }
        self.blocked.resize_with(self.columns.len(), Vec::new);
        for (b, c) in self.blocked.iter_mut().zip(&self.columns) {
            b.resize(c.len(), false);
        }
        let x0 = (((dirty.0.x - self.min.x) / self.cell).floor().max(0.0) as usize).min(self.size.0 - 1);
        let x1 = (((dirty.1.x - self.min.x) / self.cell).ceil().max(0.0) as usize).min(self.size.0 - 1);
        let z0 = (((dirty.0.z - self.min.z) / self.cell).floor().max(0.0) as usize).min(self.size.1 - 1);
        let z1 = (((dirty.1.z - self.min.z) / self.cell).ceil().max(0.0) as usize).min(self.size.1 - 1);
        let mut changed = false;
        for z in z0..=z1 {
            for x in x0..=x1 {
                for f in 0..self.column(x, z).len() {
                    let at = self.at((x, z, f));
                    let cut = carves.iter().any(|&(min, max)| {
                        at.x >= min.x && at.x < max.x && at.z >= min.z && at.z < max.z && at.y < max.y && at.y + CARVE_HEADROOM > min.y
                    });
                    changed |= self.blocked[z * self.size.0 + x][f] != cut;
                    self.blocked[z * self.size.0 + x][f] = cut;
                }
            }
        }
        if changed {
            self.islands.take();
        }
        changed
    }

    /// One can walk straight from one spot to another.
    fn straight(&self, a: Spot, b: Spot) -> bool {
        let (p, q) = (self.at(a), self.at(b));
        // Do not smooth a detour around an expensive area back through it.
        let cheap = self.cost(p).min(self.cost(q)) + 1e-4;
        let steps = ((p.distance(q) / self.cell) * 4.0).ceil().max(1.0) as usize;
        let mut s = a;
        for i in 1..=steps {
            let t = p.lerp(q, i as f32 / steps as f32);
            if self.cost(t) > cheap {
                return false;
            }
            let x = ((t.x - self.min.x) / self.cell) as i32;
            let z = ((t.z - self.min.z) / self.cell) as i32;
            let d = (x - s.0 as i32, z - s.1 as i32);
            if d == (0, 0) {
                continue;
            }
            match self.next(s, (d.0.clamp(-1, 1), d.1.clamp(-1, 1))) {
                Some(n) => s = n,
                None => return false,
            }
        }
        s == b
    }
}

/// Validates `spec` and bakes a [`NavGrid`] using caller-supplied raycast and capsule-overlap queries.
pub fn bake_with(
    spec: &NavSpec,
    raycast_down: impl Fn(Vec3, f32) -> Option<(Vec3, Vec3, f32)>,
    capsule_clear: impl Fn(f32, f32, Vec3) -> bool,
) -> Result<NavGrid, String> {
    if ![spec.cell, spec.radius, spec.height, spec.step, spec.slope].iter().all(|v| v.is_finite())
        || !spec.min.is_finite()
        || !spec.max.is_finite()
        || !(spec.max - spec.min).is_finite()
        || spec.cell < 0.05
        || spec.radius <= 0.0
        || spec.height <= spec.radius * 2.0
        || spec.step < 0.0
        || !(spec.max - spec.min).cmpgt(Vec3::ZERO).all()
    {
        return Err("nav: needs finite min < max, cell >= 0.05, radius > 0, height > 2 * radius and step >= 0".into());
    }
    let size = (((spec.max.x - spec.min.x) / spec.cell).ceil() as usize, ((spec.max.z - spec.min.z) / spec.cell).ceil() as usize);
    if size.0.saturating_mul(size.1) > MAX_CELLS {
        return Err(format!("nav: {} x {} cells are too many (at most {MAX_CELLS}); use larger cells or a smaller area", size.0, size.1));
    }
    let flat = spec.slope.clamp(0.0, 1.57).cos();
    let cap_height = (spec.height - spec.step).max(spec.radius * 2.0);
    let lift = spec.step + cap_height * 0.5 + 0.02;
    let mut columns = Vec::with_capacity(size.0 * size.1);
    for z in 0..size.1 {
        for x in 0..size.0 {
            let (px, pz) = (spec.min.x + (x as f32 + 0.5) * spec.cell, spec.min.z + (z as f32 + 0.5) * spec.cell);
            let mut floors = Vec::new();
            let mut y = spec.max.y;
            for _ in 0..256 {
                if y <= spec.min.y {
                    break;
                }
                let Some((hit_point, hit_normal, hit_distance)) = raycast_down(Vec3::new(px, y, pz), y - spec.min.y) else { break };
                if hit_distance <= 1e-4 {
                    y -= 0.1;
                    continue;
                }
                if hit_normal.y >= flat {
                    let at = hit_point + Vec3::Y * lift;
                    if capsule_clear(spec.radius, cap_height, at) {
                        floors.push(hit_point.y);
                    }
                }
                y = hit_point.y - 0.01;
            }
            floors.reverse();
            columns.push(floors);
        }
    }
    if columns.iter().all(Vec::is_empty) {
        return Err(
            "SPK-1009: nav.bake found 0 walkable cells in the requested bounds; ensure floor/ground objects have a static physics collider (`body = \"static\"`) and lie inside min..max".into(),
        );
    }
    Ok(NavGrid {
        min: spec.min,
        cell: spec.cell,
        step: spec.step,
        size,
        columns,
        blocked: Vec::new(),
        areas: Vec::new(),
        islands: Default::default(),
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NavMode {
    #[default]
    Grid,
    Mesh,
}

/// An object that walks.
#[derive(Clone, Debug)]
pub struct Agent {
    pub speed: f32,
    pub radius: f32,
    /// Arrived when this near (m).
    pub stop: f32,
    /// Turns the object along its way.
    pub turn: bool,
    /// 0..1: how much of the way this agent keeps when two of them meet. Higher values hold their
    /// line and react later; lower values give way (default 0.5).
    pub priority: f32,
    pub mode: NavMode,
    pub path: Vec<Vec3>,
    /// One entry per corner: how it is entered (walking or over a link).
    pub steps: Vec<Step>,
    pub next: usize,
    /// Planar velocity of the last step, what local avoidance reasons about.
    pub velocity: Vec3,
    pub target: Vec3,
    pub stuck: f32,
    /// Seconds without progress before the next search for another way (grows while none helps).
    pub patience: f32,
    /// The surface changed under it (a carve): plan again before the next move.
    pub replan: bool,
    pub arrived: bool,
}

impl Agent {
    pub fn arrived(&self) -> bool {
        self.arrived
    }

    /// A blocked agent still has a destination, but no route until a surface or link changes.
    pub fn walking(&self) -> bool {
        !self.arrived && !self.ahead().is_empty()
    }

    /// The corners still ahead.
    pub fn ahead(&self) -> &[Vec3] {
        &self.path[self.next.min(self.path.len())..]
    }

    /// The steps still ahead: walking or over an authored link.
    pub fn steps(&self) -> &[Step] {
        &self.steps[self.next.min(self.steps.len())..]
    }
}

/// A dynamic obstacle: an object other agents steer around, or one that cuts the walkable surface.
#[derive(Clone, Copy, Debug, Default)]
pub struct Obstacle {
    /// Cut the navmesh (only the covered tiles) instead of only steering around it.
    pub carve: bool,
    /// Extra clearance around the object's bounds, for both carving and local avoidance (m).
    pub radius: f32,
}

/// Baked surfaces, agents, runtime links, painted areas and dynamic obstacles. Rebaking one
/// representation does not discard the other.
#[derive(Debug, Default)]
pub struct Nav {
    pub grid: NavGrid,
    pub mesh: Option<NavMesh>,
    pub mode: NavMode,
    pub agents: BTreeMap<ObjectId, Agent>,
    pub obstacles: BTreeMap<ObjectId, Obstacle>,
    /// The world bounds of the carving obstacles applied to the surfaces now.
    pub carves: Vec<(ObjectId, Vec3, Vec3)>,
    /// Runtime links (`nav.link`), by handle, used by both surfaces.
    links: Vec<(u32, NavLink)>,
    next_link: u32,
    /// Painted area prices by name; `nav.area` before `nav.mark` still applies.
    prices: BTreeMap<String, f32>,
    /// Link traversals since the script host last asked (`Nav::take_traversals`).
    traversals: Vec<Traversal>,
}

impl Nav {
    pub fn remove_object(&mut self, id: ObjectId) {
        self.agents.remove(&id);
        self.obstacles.remove(&id);
    }
    pub fn mode(&self) -> NavMode {
        self.mode
    }

    pub fn mesh(&self) -> Option<&NavMesh> {
        self.mesh.as_ref()
    }

    pub fn set_grid(&mut self, grid: NavGrid) {
        self.grid = grid;
        self.mode = NavMode::Grid;
        self.agents.retain(|_, a| a.mode != NavMode::Grid);
        let regions = self.carve_regions();
        self.grid.apply_carves(&regions, carve_span(&regions));
    }

    pub fn set_mesh(&mut self, mesh: NavMesh) {
        self.mesh = Some(mesh);
        self.mode = NavMode::Mesh;
        self.agents.retain(|_, a| a.mode != NavMode::Mesh);
        let regions = self.carve_regions();
        let span = carve_span(&regions);
        if let Some(mesh) = &mut self.mesh {
            for &(id, link) in &self.links {
                if let Err(e) = mesh.add_link(id, link) {
                    log::warn!("nav: a runtime link does not land on the new mesh: {e}");
                }
            }
            mesh.apply_carves(&regions, span);
        }
    }

    pub fn path(&self, from: Vec3, to: Vec3, mode: NavMode) -> Option<Vec<Vec3>> {
        match mode {
            NavMode::Grid if !self.links.is_empty() => self.grid.path_with_links(from, to, &self.links).map(|(p, _)| p),
            NavMode::Grid => self.grid.path(from, to),
            NavMode::Mesh => self.mesh.as_ref()?.path(from, to),
        }
    }

    pub fn nearest(&self, p: Vec3, reach: f32, mode: NavMode) -> Option<Vec3> {
        match mode {
            NavMode::Grid => self.grid.nearest(p, reach),
            NavMode::Mesh => self.mesh.as_ref()?.nearest(p, reach),
        }
    }

    pub fn route(&self, from: Vec3, to: Vec3, mode: NavMode) -> Option<(Vec<Vec3>, Vec<Step>)> {
        match mode {
            NavMode::Grid if !self.links.is_empty() => self.grid.path_with_links(from, to, &self.links),
            NavMode::Grid => self.grid.path(from, to).map(|path| {
                let steps = vec![Step::Walk; path.len()];
                (path, steps)
            }),
            NavMode::Mesh => Some(self.mesh.as_ref()?.route(from, to)?.into_iter().map(|w| (w.point, w.step)).unzip()),
        }
    }

    pub fn agent(&self, id: ObjectId) -> Option<&Agent> {
        self.agents.get(&id)
    }

    pub fn stop(&mut self, id: ObjectId) -> bool {
        self.agents.remove(&id).is_some()
    }

    /// Registers (or updates) a dynamic obstacle around an object. `carve` cuts the surface where the
    /// object stands; without it agents only steer around it. The object's bounds are re-read every
    /// step, so moving it moves the obstacle.
    pub fn obstacle(&mut self, id: ObjectId, obstacle: Obstacle) {
        self.obstacles.insert(id, obstacle);
    }

    /// Stops treating the object as an obstacle; a carved surface is restored.
    pub fn remove_obstacle(&mut self, id: ObjectId) -> bool {
        self.obstacles.remove(&id).is_some()
    }

    /// The obstacle registered on an object, if any.
    pub fn obstacle_of(&self, id: ObjectId) -> Option<&Obstacle> {
        self.obstacles.get(&id)
    }

    /// Adds a runtime link between two points and returns its handle. Both surfaces use it: the grid
    /// through its search, the mesh as an extra edge.
    pub fn add_link(&mut self, link: NavLink) -> Result<u32, String> {
        if self.links.len() >= MAX_RUNTIME_LINKS {
            return Err(format!("nav.link: at most {MAX_RUNTIME_LINKS} runtime links"));
        }
        let cost_ok = (0.01..=1000.0).contains(&link.cost);
        if !link.from.is_finite() || !link.to.is_finite() || link.from == link.to || !cost_ok {
            return Err("nav.link: endpoints must be distinct and finite, cost in [0.01, 1000]".into());
        }
        // A link joins two places on the baked surface; an anchor in the air (or outside the bake) would never be
        // reachable. The mesh surface has the same check in `NavMesh::add_link`.
        if self.mode == NavMode::Grid && (self.grid.nearest(link.from, 2.0).is_none() || self.grid.nearest(link.to, 2.0).is_none()) {
            return Err("nav.link: both endpoints must be on the baked surface".into());
        }
        let id = self.next_link.max(1);
        if let Some(mesh) = &mut self.mesh {
            mesh.add_link(id, link)?;
        }
        self.next_link = id + 1;
        self.links.push((id, link));
        for agent in self.agents.values_mut() {
            if !agent.arrived() && !agent.walking() {
                agent.replan = true;
            }
        }
        Ok(id)
    }

    /// Removes a runtime link by handle; false when it was already gone.
    pub fn remove_link(&mut self, id: u32) -> bool {
        let before = self.links.len();
        self.links.retain(|&(handle, _)| handle != id);
        if self.links.len() == before {
            return false;
        }
        if let Some(mesh) = &mut self.mesh {
            mesh.remove_link(id);
        }
        // Routes store their own copies of the link's corners, not a reference to the graph.
        for agent in self.agents.values_mut() {
            if agent.steps().contains(&Step::Link(Some(id))) {
                agent.replan = true;
            }
        }
        true
    }

    /// The runtime links, by handle.
    pub fn links(&self) -> &[(u32, NavLink)] {
        &self.links
    }

    /// Paints a volume with an area name; the path search multiplies distance inside it by the price
    /// of the name (see [`Nav::price`]). Later volumes win where they overlap.
    pub fn mark(&mut self, name: &str, min: Vec3, max: Vec3) -> bool {
        if name.is_empty() || !min.is_finite() || !max.is_finite() || !min.cmple(max).all() {
            return false;
        }
        let cost = self.price_of(name);
        let area = NavArea { name: name.to_owned(), min, max, cost };
        self.grid.paint(area.clone());
        if let Some(mesh) = &mut self.mesh {
            mesh.paint(area);
        }
        true
    }

    /// Sets the distance multiplier of an area name (`1` is the default road). Returns true when a
    /// painted volume or a mesh area carries the name.
    pub fn price(&mut self, name: &str, cost: f32) -> bool {
        if name.is_empty() || !(0.01..=1000.0).contains(&cost) {
            return false;
        }
        self.prices.insert(name.to_owned(), cost);
        let in_grid = self.grid.price(name, cost);
        let in_mesh = self.mesh.as_mut().is_some_and(|m| m.price(name, cost));
        in_grid || in_mesh
    }

    fn price_of(&self, name: &str) -> f32 {
        self.prices.get(name).copied().unwrap_or(1.0)
    }

    /// The link traversals since the last call, oldest first.
    pub fn take_traversals(&mut self) -> Vec<Traversal> {
        std::mem::take(&mut self.traversals)
    }

    pub fn push_traversal(&mut self, agent: ObjectId, link: u32) {
        const MAX_PENDING: usize = 4_096; // a bounded queue: a game that never reads them cannot grow it without end
        if self.traversals.len() < MAX_PENDING {
            self.traversals.push(Traversal { agent, link });
        }
    }

    /// The carve volumes as AABBs, for the surfaces.
    pub fn carve_regions(&self) -> Vec<(Vec3, Vec3)> {
        self.carves.iter().map(|&(_, min, max)| (min, max)).collect()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

pub fn carve_span(regions: &[(Vec3, Vec3)]) -> (Vec3, Vec3) {
    regions.iter().fold((Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)), |(lo, hi), &(min, max)| (lo.min(min), hi.max(max)))
}

pub fn union_span(a: (Vec3, Vec3), b: (Vec3, Vec3)) -> (Vec3, Vec3) {
    (a.0.min(b.0), a.1.max(b.1))
}

/// Authored navigation agent component (persisted in `.scene`/`.prefab` and editable in the Inspector).
#[derive(Clone, Debug, PartialEq, spark_reflect::Reflect)]
pub struct NavAgent {
    /// Walking speed in metres per second.
    #[reflect(unit = "m/s", range = 0.05..=100.0)]
    pub speed: f32,
    /// Agent avoidance radius in metres.
    #[reflect(unit = "m", range = 0.05..=10.0)]
    pub radius: f32,
    /// Stopping distance to the target in metres.
    #[reflect(unit = "m", range = 0.0..=10.0)]
    pub stop: f32,
    /// Turns the object along its movement direction.
    pub turn: bool,
    /// Local avoidance priority in `0..=1`.
    #[reflect(range = 0.0..=1.0)]
    pub priority: f32,
}

impl Default for NavAgent {
    fn default() -> Self {
        Self { speed: 4.0, radius: 0.4, stop: 0.25, turn: true, priority: 0.5 }
    }
}

/// Authored navigation obstacle component (persisted in `.scene`/`.prefab` and editable in the Inspector).
#[derive(Clone, Debug, PartialEq, spark_reflect::Reflect)]
pub struct NavObstacle {
    /// Obstacle clearance radius in metres (`0` = derive from object bounds).
    #[reflect(unit = "m", range = 0.0..=100.0)]
    pub radius: f32,
    /// Cuts holes out of the baked navigation surface when true.
    pub carve: bool,
}

impl Default for NavObstacle {
    fn default() -> Self {
        Self { radius: 0.5, carve: true }
    }
}

//! Polygon navigation over a layered walkable-height bake. Only cleared cell edges become portals;
//! coplanar cells of the same area merge into convex rectangles. A route searches the polygon graph,
//! then pulls a string through the chosen portals. Steps and authored links break the planar corridor.
//!
//! The bake source (the grid, its clearance-tested edges and the painted areas) stays in the mesh, so a
//! dynamic obstacle can cut the tiles it covers and re-tile the polygons without asking physics again.

use std::collections::{BTreeMap, BinaryHeap};

use glam::Vec3;

use super::{NavGrid, NavSpec, Spot, Step};

/// A sample that is not a portal.
const NONE: usize = usize::MAX;

/// Paint the walkable samples in this world-space volume. Later volumes win overlaps.
#[derive(Clone, Debug)]
pub struct NavArea {
    pub min: Vec3,
    pub max: Vec3,
    pub name: String,
    /// Distance multiplier in this area. 1 is the default, greater values discourage travel.
    pub cost: f32,
}

/// An authored traversal across a gap, between floors, or through a special connection.
#[derive(Clone, Copy, Debug)]
pub struct NavLink {
    pub from: Vec3,
    pub to: Vec3,
    pub bidirectional: bool,
    pub cost: f32,
}

impl NavArea {
    pub(crate) fn shift(&mut self, by: Vec3) {
        self.min += by;
        self.max += by;
    }
}

impl NavLink {
    pub(crate) fn shift(&mut self, by: Vec3) {
        self.from += by;
        self.to += by;
    }
}

#[derive(Clone, Copy, Debug)]
pub struct NavPolygon {
    pub min: Vec3,
    pub max: Vec3,
    /// 0 is the default; other indices refer to the paint volumes in bake order, starting at 1.
    pub area: usize,
}

impl NavPolygon {
    pub fn vertices(self) -> [Vec3; 4] {
        [self.min, Vec3::new(self.max.x, self.min.y, self.min.z), self.max, Vec3::new(self.min.x, self.min.y, self.max.z)]
    }

    fn project(self, p: Vec3) -> Vec3 {
        p.clamp(self.min, self.max)
    }

    fn center(self) -> Vec3 {
        self.min * 0.5 + self.max * 0.5
    }
}

/// A link as an edge: its cost multiplier and the runtime handle callbacks hear about.
#[derive(Clone, Copy, Debug)]
struct Link {
    cost: f32,
    event: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
struct Edge {
    to: usize,
    portal: [Vec3; 2], // left then right, looking in the direction of travel
    exit: Vec3,        // used when crossing to another elevation or taking a link
    link: Option<Link>,
}

impl Edge {
    fn entry(self) -> Vec3 {
        self.portal[0] * 0.5 + self.portal[1] * 0.5
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Waypoint {
    pub(super) point: Vec3,
    /// Walking, or the handle of the runtime link this corner ends.
    pub(super) step: Step,
}

/// One walkable sample: its place, point and painted area.
#[derive(Clone, Copy, Debug)]
struct Sample {
    spot: Spot,
    point: Vec3,
    area: usize,
}

#[derive(Debug)]
pub struct NavMesh {
    polygons: Vec<NavPolygon>,
    edges: Vec<Vec<Edge>>,
    areas: Vec<(String, f32)>,
    index: Vec<Region>,
    order: Vec<usize>,
    /// The bake source: samples and the portal each one has along +x and +z (`NONE` when blocked by
    /// a wall, a step or a carve). A carve marks places in `grid` and only re-tiles, never re-bakes.
    grid: NavGrid,
    starts: Vec<usize>,
    samples: Vec<Sample>,
    clear: Vec<[usize; 2]>,
    authored: Vec<NavLink>,
    runtime: Vec<(u32, NavLink)>,
}

/// A small BVH for repeated endpoint projection, without allocating a search buffer per query.
#[derive(Debug)]
struct Region {
    bounds: NavPolygon,
    indices: std::ops::Range<usize>,
    children: Option<[usize; 2]>,
}

fn index_regions(polys: &[NavPolygon], order: &mut [usize], index: &mut Vec<Region>, start: usize) -> usize {
    let id = index.len();
    let mut bounds = polys[order[0]];
    for &p in &order[1..] {
        bounds.min = bounds.min.min(polys[p].min);
        bounds.max = bounds.max.max(polys[p].max);
    }
    let indices = start..start + order.len();
    index.push(Region { bounds, indices, children: None });
    if order.len() > 8 {
        let size = bounds.max - bounds.min;
        let axis = if size.x >= size.y && size.x >= size.z {
            0
        } else if size.y >= size.z {
            1
        } else {
            2
        };
        let mid = order.len() / 2;
        order.select_nth_unstable_by(mid, |&a, &b| polys[a].center()[axis].total_cmp(&polys[b].center()[axis]).then(a.cmp(&b)));
        let (left, right) = order.split_at_mut(mid);
        let l = index_regions(polys, left, index, start);
        let r = index_regions(polys, right, index, start + mid);
        index[id].children = Some([l, r]);
    }
    id
}

pub fn bake_mesh_with(
    grid: &NavGrid,
    spec: &NavSpec,
    areas: &[NavArea],
    links: &[NavLink],
    clear: impl Fn(Vec3, Vec3) -> bool,
) -> Result<NavMesh, String> {
    const MAX_PAINT: usize = 128;
    const MAX_LINKS: usize = 4_096;
    if areas.len() > MAX_PAINT || links.len() > MAX_LINKS {
        return Err(format!("nav.bake_mesh: at most {MAX_PAINT} areas and {MAX_LINKS} links"));
    }
    let cost_ok = |c: f32| (0.01..=1000.0).contains(&c);
    if areas.iter().any(|a| !a.min.is_finite() || !a.max.is_finite() || !a.min.cmple(a.max).all() || a.name.is_empty() || !cost_ok(a.cost))
    {
        return Err("nav.bake_mesh: areas need a name, finite min <= max and cost in [0.01, 1000]".into());
    }
    if links.iter().any(|l| !l.from.is_finite() || !l.to.is_finite() || l.from == l.to || !cost_ok(l.cost)) {
        return Err("nav.bake_mesh: links need distinct finite endpoints and cost in [0.01, 1000]".into());
    }
    let _ = spec;
    NavMesh::from_grid(grid, areas, links, clear)
}

impl NavMesh {
    pub(crate) fn shift(&mut self, by: Vec3) {
        for polygon in self.polygons.iter_mut().chain(self.index.iter_mut().map(|region| &mut region.bounds)) {
            polygon.min += by;
            polygon.max += by;
        }
        for edge in self.edges.iter_mut().flatten() {
            edge.portal.iter_mut().for_each(|p| *p += by);
            edge.exit += by;
        }
        self.grid.shift(by);
        self.samples.iter_mut().for_each(|s| s.point += by);
        self.authored.iter_mut().chain(self.runtime.iter_mut().map(|(_, link)| link)).for_each(|link| link.shift(by));
    }

    pub fn from_grid(grid: &NavGrid, areas: &[NavArea], links: &[NavLink], clear: impl Fn(Vec3, Vec3) -> bool) -> Result<Self, String> {
        const MAX_SAMPLES: usize = 1_000_000;
        let count = grid.len();
        if count > MAX_SAMPLES {
            return Err(format!("nav.bake_mesh: too many walkable samples ({count}, limit {MAX_SAMPLES})"));
        }
        let (starts, samples) = samples_of(grid, areas);
        let clear = clearance(grid, &starts, &samples, clear);
        let palette = std::iter::once(("default".to_owned(), 1.0)).chain(areas.iter().map(|a| (a.name.clone(), a.cost))).collect();
        let mut mesh = Self::assemble(grid.clone(), starts, samples, clear, palette);
        for (i, &link) in links.iter().enumerate() {
            mesh.connect_link(None, link).map_err(|e| format!("nav.bake_mesh: link {}: {e}", i + 1))?;
        }
        mesh.authored = links.to_vec();
        Ok(mesh)
    }

    /// Builds the polygons and portals from samples and their already-tested cell edges. This is the
    /// only step a carve repeats: no physics query is made again.
    fn assemble(grid: NavGrid, starts: Vec<usize>, samples: Vec<Sample>, clear: Vec<[usize; 2]>, areas: Vec<(String, f32)>) -> Self {
        let count = samples.len();
        let edges = &clear;
        let blocked = |i: usize| grid.is_blocked(samples[i].spot.0, samples[i].spot.1, samples[i].spot.2);

        let mut polygons = Vec::new();
        let mut owner = vec![NONE; count];
        for (i, &Sample { spot: s, point: at, area }) in samples.iter().enumerate() {
            if owner[i] != NONE || blocked(i) {
                continue;
            }
            let mut row = vec![i];
            let fits = |j: usize, owner: &[usize]| {
                j != NONE
                    && owner[j] == NONE
                    && !grid.is_blocked(samples[j].spot.0, samples[j].spot.1, samples[j].spot.2)
                    && samples[j].area == area
                    && (samples[j].point.y - at.y).abs() < 1e-4
            };
            while let Some(&j) = row.last() {
                let next = edges[j][0];
                if !fits(next, &owner) {
                    break;
                }
                row.push(next);
            }
            let (cols, mut rows) = (row.len(), 0);
            let mut below = Vec::with_capacity(cols);
            loop {
                rows += 1;
                for &j in &row {
                    owner[j] = polygons.len();
                }
                below.clear();
                for &j in &row {
                    let k = edges[j][1];
                    if !fits(k, &owner) || below.last().is_some_and(|&l: &usize| edges[l][0] != k) {
                        break;
                    }
                    below.push(k);
                }
                if below.len() != cols {
                    break;
                }
                std::mem::swap(&mut row, &mut below);
            }
            let at_edge = |x, z| Vec3::new(grid.min.x + x as f32 * grid.cell, at.y, grid.min.z + z as f32 * grid.cell);
            polygons.push(NavPolygon { min: at_edge(s.0, s.1), max: at_edge(s.0 + cols, s.1 + rows), area });
        }

        let mut portals: BTreeMap<(usize, usize, usize), Vec<usize>> = BTreeMap::new();
        for (i, &Sample { spot: s, .. }) in samples.iter().enumerate() {
            if owner[i] == NONE {
                continue;
            }
            for (axis, &j) in edges[i].iter().enumerate() {
                if j != NONE && owner[j] != NONE && owner[i] != owner[j] {
                    portals.entry((owner[i], owner[j], axis)).or_default().push(if axis == 0 { s.1 } else { s.0 });
                }
            }
        }
        let order = (0..polygons.len()).collect();
        let mut mesh = Self {
            edges: vec![Vec::new(); polygons.len()],
            polygons,
            areas,
            index: Vec::new(),
            order,
            grid,
            starts,
            samples,
            clear,
            authored: Vec::new(),
            runtime: Vec::new(),
        };
        if !mesh.order.is_empty() {
            index_regions(&mesh.polygons, &mut mesh.order, &mut mesh.index, 0);
        }
        for ((a, b, axis), mut line) in portals {
            line.sort_unstable();
            line.dedup();
            let p = mesh.polygons[a];
            for span in line.chunk_by(|&a, &b| a + 1 == b) {
                let lo = (span[0] as f32 + 0.025) * mesh.grid.cell;
                let hi = (span[span.len() - 1] as f32 + 0.975) * mesh.grid.cell;
                let [left, right] = if axis == 0 {
                    [Vec3::new(p.max.x, p.min.y, mesh.grid.min.z + hi), Vec3::new(p.max.x, p.min.y, mesh.grid.min.z + lo)]
                } else {
                    [Vec3::new(mesh.grid.min.x + lo, p.min.y, p.max.z), Vec3::new(mesh.grid.min.x + hi, p.min.y, p.max.z)]
                };
                mesh.connect(a, b, [left, right], None, true);
            }
        }
        mesh
    }

    /// A valid link can temporarily lose an endpoint to a carve. Keep its definition for the next
    /// rebuild, but never keep the old walkable polygons just because that link cannot connect.
    fn rebuild(&mut self) {
        let mut fresh = Self::assemble(
            std::mem::take(&mut self.grid),
            std::mem::take(&mut self.starts),
            std::mem::take(&mut self.samples),
            std::mem::take(&mut self.clear),
            std::mem::take(&mut self.areas),
        );
        for &link in &self.authored {
            let _ = fresh.connect_link(None, link);
        }
        for &(id, link) in &self.runtime {
            let _ = fresh.connect_link(Some(id), link);
        }
        fresh.authored = std::mem::take(&mut self.authored);
        fresh.runtime = std::mem::take(&mut self.runtime);
        *self = fresh;
    }

    fn connect(&mut self, a: usize, b: usize, portal: [Vec3; 2], link: Option<(Vec3, f32, Option<u32>)>, reverse: bool) {
        let entry = portal[0] * 0.5 + portal[1] * 0.5;
        let exit = link.map_or(entry.with_y(self.polygons[b].min.y), |(to, _, _)| to);
        let link = link.map(|(_, cost, event)| Link { cost, event });
        self.edges[a].push(Edge { to: b, portal, exit, link });
        if reverse {
            let back = if link.is_some() { [exit; 2] } else { [portal[1].with_y(exit.y), portal[0].with_y(exit.y)] };
            self.edges[b].push(Edge { to: a, portal: back, exit: entry, link });
        }
    }

    fn connect_link(&mut self, id: Option<u32>, link: NavLink) -> Result<(), String> {
        let OnMesh { a, b, from, to } = self.link_ends(link)?;
        self.connect(a, b, [from; 2], Some((to, link.cost, id)), link.bidirectional);
        Ok(())
    }

    fn link_ends(&self, link: NavLink) -> Result<OnMesh, String> {
        let Some((a, from)) = self.project(link.from, self.grid.cell * 1.5) else {
            return Err("the start is not near a polygon".into());
        };
        let Some((b, to)) = self.project(link.to, self.grid.cell * 1.5) else {
            return Err("the end is not near a polygon".into());
        };
        if a == b {
            return Err("both endpoints are on the same polygon".into());
        }
        Ok(OnMesh { a, b, from, to })
    }

    /// Adds a runtime link edge (see [`super::Nav::add_link`]); the handle rides along for callbacks.
    pub fn add_link(&mut self, id: u32, link: NavLink) -> Result<(), String> {
        if !link.from.is_finite() || !link.to.is_finite() || link.from == link.to || !(0.01..=1000.0).contains(&link.cost) {
            return Err("nav.link: endpoints must be distinct and finite, cost in [0.01, 1000]".into());
        }
        self.connect_link(Some(id), link)?;
        self.runtime.push((id, link));
        Ok(())
    }

    /// Removes a runtime link; the polygon graph is rebuilt so no edge keeps pointing at it.
    pub fn remove_link(&mut self, id: u32) {
        self.runtime.retain(|&(handle, _)| handle != id);
        self.rebuild();
    }

    /// Cuts (or restores) the tiles a dynamic obstacle covers and re-tiles the polygons. Only the
    /// samples in `dirty` change; the polygons are rebuilt from the stored samples, not from physics.
    pub fn apply_carves(&mut self, carves: &[(Vec3, Vec3)], dirty: (Vec3, Vec3)) -> bool {
        let changed = self.grid.apply_carves(carves, dirty);
        if changed {
            self.rebuild();
        }
        changed
    }

    /// Paints a volume with an area name; later volumes win, as in the bake.
    pub fn paint(&mut self, area: NavArea) {
        let index = match self.areas.iter().position(|(name, _)| name == &area.name) {
            Some(i) => i,
            None => {
                self.areas.push((area.name.clone(), area.cost));
                self.areas.len() - 1
            }
        };
        for sample in &mut self.samples {
            if sample.point.cmpge(area.min).all() && sample.point.cmple(area.max).all() {
                sample.area = index;
            }
        }
        self.rebuild();
    }

    /// Sets the distance multiplier of an area name. Returns true when the mesh has that area.
    pub fn price(&mut self, name: &str, cost: f32) -> bool {
        let mut hit = false;
        for (area, current) in &mut self.areas {
            if area == name {
                *current = cost;
                hit = true;
            }
        }
        hit
    }

    pub fn polygons(&self) -> &[NavPolygon] {
        &self.polygons
    }

    pub fn area_name(&self, polygon: NavPolygon) -> &str {
        &self.areas[polygon.area].0
    }

    pub fn nearest(&self, p: Vec3, reach: f32) -> Option<Vec3> {
        self.project(p, reach).map(|(_, p)| p)
    }

    fn project(&self, p: Vec3, reach: f32) -> Option<(usize, Vec3)> {
        if self.index.is_empty() || !p.is_finite() || reach < 0.0 || !reach.is_finite() {
            return None;
        }
        let mut best = (reach * reach, usize::MAX, Vec3::ZERO);
        self.closest(0, p, &mut best);
        (best.1 != usize::MAX).then_some((best.1, best.2))
    }

    fn closest(&self, i: usize, p: Vec3, best: &mut (f32, usize, Vec3)) {
        let node = &self.index[i];
        if node.bounds.project(p).distance_squared(p) > best.0 {
            return;
        }
        if let Some([a, b]) = node.children {
            let d = |i: usize| self.index[i].bounds.project(p).distance_squared(p);
            let (near, far) = if d(a) <= d(b) { (a, b) } else { (b, a) };
            self.closest(near, p, best);
            self.closest(far, p, best);
        } else {
            for &j in &self.order[node.indices.clone()] {
                let q = self.polygons[j].project(p);
                let d = q.distance_squared(p);
                if d < best.0 || (d == best.0 && j < best.1) {
                    *best = (d, j, q);
                }
            }
        }
    }

    pub fn path(&self, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
        Some(self.route(from, to)?.into_iter().map(|w| w.point).collect())
    }

    pub(super) fn route(&self, from: Vec3, to: Vec3) -> Option<Vec<Waypoint>> {
        let ((a, start), (b, goal)) = (self.project(from, 2.0)?, self.project(to, 2.0)?);
        let center = |i: usize| self.polygons[i].center();
        let weight = |i: usize| self.areas[self.polygons[i].area].1;
        // The cheapest metre of this mesh, so the estimate never exceeds the real cost even with cheap links or areas.
        let links = self.edges.iter().flatten().filter_map(|e| e.link.as_ref()).map(|l| l.cost);
        let min_cost = self.areas.iter().map(|a| a.1).chain(links).fold(1.0, f32::min);
        let h = |i: usize| center(i).distance(center(b)) * min_cost;
        let mut best = vec![f32::INFINITY; self.polygons.len()];
        let mut prev = vec![None; best.len()];
        let mut queue = BinaryHeap::from([super::Open(h(a), (a, 0, 0))]);
        best[a] = 0.0;
        while let Some(super::Open(f, (i, _, _))) = queue.pop() {
            if i == b {
                break;
            }
            if f > best[i] + h(i) {
                continue;
            }
            for (e, edge) in self.edges[i].iter().enumerate() {
                let j = edge.to;
                let entry = edge.entry();
                let dist = center(i).distance(entry) * weight(i)
                    + entry.distance(edge.exit) * edge.link.map_or((weight(i) + weight(j)) * 0.5, |l| l.cost)
                    + edge.exit.distance(center(j)) * weight(j);
                if best[i] + dist < best[j] {
                    best[j] = best[i] + dist;
                    prev[j] = Some((i, e));
                    queue.push(super::Open(best[j] + h(j), (j, 0, 0)));
                }
            }
        }
        let mut corridor = Vec::new();
        let mut at = b;
        while at != a {
            let (i, e) = prev[at]?;
            corridor.push(self.edges[i][e]);
            at = i;
        }
        let mut out = Vec::new();
        let mut portals = Vec::new();
        let mut cur = start;
        if start.distance_squared(from) > 1e-6 {
            out.push(Waypoint { point: start, step: Step::Walk });
        }
        for edge in corridor.into_iter().rev() {
            if edge.link.is_some() {
                pull(cur, edge.entry(), &mut portals, &mut out);
                out.push(Waypoint { point: edge.exit, step: Step::Link(edge.link.and_then(|l| l.event)) });
                cur = edge.exit;
            } else if edge.entry().y != edge.exit.y {
                pull(cur, edge.entry(), &mut portals, &mut out);
                out.push(Waypoint { point: edge.exit, step: Step::Link(None) });
                cur = edge.exit;
            } else {
                portals.push(edge.portal);
            }
        }
        pull(cur, goal, &mut portals, &mut out);
        Some(out)
    }
}

/// The two ends of a link, both projected onto their polygons.
struct OnMesh {
    a: usize,
    b: usize,
    from: Vec3,
    to: Vec3,
}

/// Every place of the grid as a sample, with the painted area it falls in (later volumes win).
fn samples_of(grid: &NavGrid, areas: &[NavArea]) -> (Vec<usize>, Vec<Sample>) {
    let (width, _) = grid.size;
    let mut starts = Vec::with_capacity(grid.size.0 * grid.size.1 + 1);
    let mut samples = Vec::with_capacity(grid.len());
    for (column, floors) in grid.columns().enumerate() {
        starts.push(samples.len());
        for f in 0..floors.len() {
            let s = (column % width, column / width, f);
            let p = grid.at(s);
            let area = areas.iter().rposition(|a| p.cmpge(a.min).all() && p.cmple(a.max).all()).map_or(0, |a| a + 1);
            samples.push(Sample { spot: s, point: p, area });
        }
    }
    (starts, samples)
}

/// The sampled place each cell has along +x and +z, when a body fits through (`NONE` otherwise).
fn clearance(grid: &NavGrid, _starts: &[usize], samples: &[Sample], clear: impl Fn(Vec3, Vec3) -> bool) -> Vec<[usize; 2]> {
    let (width, depth) = grid.size;
    let mut starts = vec![0; grid.size.0 * grid.size.1 + 1];
    for (column, floors) in grid.columns().enumerate() {
        starts[column + 1] = starts[column] + floors.len();
    }
    let sample_id = |(x, z, f): Spot| starts[z * width + x] + f;
    // A layer has at most one portal in a cardinal direction. Consider the closest adjacent
    // floor first and do not bridge to another deck simply because a wall blocks that floor.
    let mut edges = vec![[NONE; 2]; samples.len()];
    for (i, &Sample { spot: (x, z, _), point: at, .. }) in samples.iter().enumerate() {
        for (axis, nx, nz) in [(0, x + 1, z), (1, x, z + 1)] {
            if nx >= width || nz >= depth {
                continue;
            }
            let floors = grid.column(nx, nz);
            let f = floors.partition_point(|&y| y < at.y);
            if let Some((f, _)) = [f, f.wrapping_sub(1)]
                .into_iter()
                .filter_map(|f| Some((f, (floors.get(f)? - at.y).abs())))
                .filter(|&(_, dy)| dy <= grid.step)
                .min_by(|a, b| a.1.total_cmp(&b.1))
            {
                let j = sample_id((nx, nz, f));
                if clear(at, samples[j].point) {
                    edges[i][axis] = j;
                }
            }
        }
    }
    edges
}

/// Planar funnel (negative signed area = counterclockwise in XZ). A degenerate final portal is the goal.
fn pull(start: Vec3, end: Vec3, portals: &mut Vec<[Vec3; 2]>, out: &mut Vec<Waypoint>) {
    let cross = |a: Vec3, b: Vec3, c: Vec3| (c.x - a.x) * (b.z - a.z) - (b.x - a.x) * (c.z - a.z);
    let mut append = |point| {
        if out.last().is_none_or(|w| w.point != point) {
            out.push(Waypoint { point, step: Step::Walk });
        }
    };
    portals.push([end; 2]);
    let (mut root, mut l, mut r) = (start, start, start);
    let (mut li, mut ri, mut i) = (0, 0, 0);
    while let Some(&[left, right]) = portals.get(i) {
        if cross(root, r, right) <= 0.0 {
            if root == r || cross(root, l, right) > 0.0 {
                (r, ri) = (right, i);
            } else {
                append(l);
                (root, r) = (l, l);
                (ri, i) = (li, li + 1);
                continue;
            }
        }
        if cross(root, l, left) >= 0.0 {
            if root == l || cross(root, r, left) < 0.0 {
                (l, li) = (left, i);
            } else {
                append(r);
                (root, l) = (r, r);
                (li, i) = (ri, ri + 1);
                continue;
            }
        }
        i += 1;
    }
    portals.clear();
    append(end);
}

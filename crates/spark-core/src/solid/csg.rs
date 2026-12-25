//! Joining and cutting closed bodies made of flat polygons.
//!
//! The planes of one body form a tree that tells what is inside of it. The polygons of the other body are split only where
//! a plane really separates the part inside from the part outside, so a wall with a door stays a handful of polygons.

use std::collections::HashMap;

use glam::{DVec3, Vec2, Vec3};

/// Points closer to a plane than this lie on it, in metres.
const NEAR: f64 = 2e-5;
/// Planes in a row a tree may have; the search is recursive.
const DEPTH: usize = 500;
/// Polygons a body may be cut into.
const POLYGONS: usize = 60_000;

#[derive(Clone, Copy, Debug)]
pub(super) struct Corner {
    pub at: DVec3,
    pub normal: Vec3,
    pub uv: Vec2,
}

impl Corner {
    fn between(&self, other: &Self, t: f64) -> Self {
        Self {
            at: self.at.lerp(other.at, t),
            normal: self.normal.lerp(other.normal, t as f32).normalize_or(self.normal),
            uv: self.uv.lerp(other.uv, t as f32),
        }
    }
}

/// A flat convex polygon, counter-clockwise from outside.
#[derive(Clone, Debug)]
pub(super) struct Polygon {
    pub corners: Vec<Corner>,
    pub normal: DVec3,
    pub offset: f64,
    /// Which material it has.
    pub paint: u32,
    /// The face it is a part of, when it belongs to the solid itself.
    pub face: Option<u32>,
}

impl Polygon {
    /// `None` for one without an area.
    pub fn new(corners: Vec<Corner>, paint: u32, face: Option<u32>) -> Option<Self> {
        let mut normal = DVec3::ZERO;
        for (i, a) in corners.iter().enumerate() {
            normal += (a.at - corners[0].at).cross(corners[(i + 1) % corners.len()].at - corners[0].at);
        }
        let normal = normal.try_normalize()?;
        let offset = corners.iter().map(|c| c.at.dot(normal)).sum::<f64>() / corners.len() as f64;
        Some(Self { corners, normal, offset, paint, face })
    }

    pub fn flip(&mut self) {
        self.corners.reverse();
        for c in &mut self.corners {
            c.normal = -c.normal;
        }
        self.normal = -self.normal;
        self.offset = -self.offset;
    }

    fn part(&self, corners: Vec<Corner>) -> Option<Self> {
        (corners.len() >= 3).then(|| Self { corners, ..self.bare() })
    }

    fn bare(&self) -> Self {
        Self { corners: Vec::new(), normal: self.normal, offset: self.offset, paint: self.paint, face: self.face }
    }

    /// Which side of a plane it is on, or the parts in front of it and behind it.
    fn split(&self, normal: DVec3, offset: f64) -> Side {
        let far: Vec<f64> = self.corners.iter().map(|c| c.at.dot(normal) - offset).collect();
        let (front, back) = (far.iter().any(|d| *d > NEAR), far.iter().any(|d| *d < -NEAR));
        match (front, back) {
            (false, false) => return Side::On(self.normal.dot(normal) > 0.0),
            (true, false) => return Side::Front,
            (false, true) => return Side::Back,
            _ => {}
        }
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for i in 0..far.len() {
            let j = (i + 1) % far.len();
            let (d, e) = (far[i], far[j]);
            if d >= -NEAR {
                a.push(self.corners[i]);
            }
            if d <= NEAR {
                b.push(self.corners[i]);
            }
            if (d > NEAR && e < -NEAR) || (d < -NEAR && e > NEAR) {
                let c = self.corners[i].between(&self.corners[j], d / (d - e));
                a.push(c);
                b.push(c);
            }
        }
        match (self.part(a), self.part(b)) {
            (Some(a), Some(b)) => Side::Both(a, b),
            (Some(_), None) => Side::Front,
            _ => Side::Back,
        }
    }
}

enum Side {
    Front,
    Back,
    /// In the plane; whether it looks the same way.
    On(bool),
    Both(Polygon, Polygon),
}

/// Where a piece of a polygon is against the other body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Outside,
    Inside,
    /// On its surface, looking the same way or the other way.
    Same,
    Opposite,
}

#[derive(Clone, Copy)]
enum Branch {
    Outside,
    Inside,
    Node(u32),
}

struct Node {
    normal: DVec3,
    offset: f64,
    front: Branch,
    back: Branch,
}

struct Tree {
    nodes: Vec<Node>,
    root: Branch,
}

impl Tree {
    fn new(polygons: &[Polygon]) -> Result<Self, String> {
        let mut tree = Self { nodes: Vec::new(), root: Branch::Outside };
        let mut work: Vec<(Vec<Polygon>, usize, bool, usize)> = vec![(polygons.to_vec(), usize::MAX, false, 0)];
        while let Some((list, parent, front, depth)) = work.pop() {
            if depth > DEPTH || tree.nodes.len() > POLYGONS {
                return Err("the shape is too complicated to be joined or cut: use fewer faces".into());
            }
            // The one in the middle keeps the tree of a long row of walls from becoming a chain.
            let plane = &list[list.len() / 2];
            let (normal, offset) = (plane.normal, plane.offset);
            let id = tree.nodes.len();
            tree.nodes.push(Node { normal, offset, front: Branch::Outside, back: Branch::Inside });
            let branch = Branch::Node(id as u32);
            match tree.nodes.get_mut(parent) {
                None => tree.root = branch,
                Some(p) if front => p.front = branch,
                Some(p) => p.back = branch,
            }
            let (mut ahead, mut behind) = (Vec::new(), Vec::new());
            for (i, p) in list.iter().enumerate() {
                if i == list.len() / 2 {
                    continue;
                }
                match p.split(normal, offset) {
                    Side::On(_) => {}
                    Side::Front => ahead.push(p.clone()),
                    Side::Back => behind.push(p.clone()),
                    Side::Both(a, b) => {
                        ahead.push(a);
                        behind.push(b);
                    }
                }
            }
            for (list, front) in [(ahead, true), (behind, false)] {
                if !list.is_empty() {
                    work.push((list, id, front, depth + 1));
                }
            }
        }
        Ok(tree)
    }

    /// Splits a polygon into pieces that are wholly inside, outside or on the surface.
    fn place(&self, branch: Branch, polygon: &Polygon, out: &mut Vec<(Polygon, Place)>) {
        let node = match branch {
            Branch::Outside => return out.push((polygon.clone(), Place::Outside)),
            Branch::Inside => return out.push((polygon.clone(), Place::Inside)),
            Branch::Node(i) => &self.nodes[i as usize],
        };
        let start = out.len();
        match polygon.split(node.normal, node.offset) {
            Side::Front => return self.place(node.front, polygon, out),
            Side::Back => return self.place(node.back, polygon, out),
            Side::Both(a, b) => {
                self.place(node.front, &a, out);
                self.place(node.back, &b, out);
            }
            Side::On(same) => {
                // What is right before the surface and right behind it says whether it is the surface of the body here.
                let (before, behind) = if same { (node.front, node.back) } else { (node.back, node.front) };
                let mut first = Vec::new();
                self.place(before, polygon, &mut first);
                for (piece, a) in first {
                    let from = out.len();
                    self.place(behind, &piece, out);
                    for (_, b) in &mut out[from..] {
                        *b = match (a == Place::Inside, *b == Place::Inside) {
                            (true, true) => Place::Inside,
                            (false, false) => Place::Outside,
                            (false, true) => Place::Same,
                            (true, false) => Place::Opposite,
                        };
                    }
                }
            }
        }
        // Nothing separates the pieces after all.
        let place = out[start].1;
        if out.len() > start + 1 && out[start..].iter().all(|p| p.1 == place) {
            out.truncate(start);
            out.push((polygon.clone(), place));
        }
    }
}

/// What a body does to another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Join {
    Union,
    Subtract,
    Common,
}

fn bounds(polygons: &[Polygon]) -> (DVec3, DVec3) {
    let points = polygons.iter().flat_map(|p| &p.corners).map(|c| c.at);
    points.fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(lo, hi), p| (lo.min(p), hi.max(p)))
}

fn apart(a: &[Polygon], b: &[Polygon]) -> bool {
    let ((a0, a1), (b0, b1)) = (bounds(a), bounds(b));
    (a0 - NEAR).cmpgt(b1).any() || (b0 - NEAR).cmpgt(a1).any()
}

pub(super) fn combine(a: Vec<Polygon>, mut b: Vec<Polygon>, join: Join) -> Result<Vec<Polygon>, String> {
    if a.is_empty() || b.is_empty() || apart(&a, &b) {
        return Ok(match join {
            Join::Union => a.into_iter().chain(b).collect(),
            Join::Subtract => a,
            Join::Common => Vec::new(),
        });
    }
    let (first, second) = (Tree::new(&a)?, Tree::new(&b)?);
    let mut out = Vec::with_capacity(a.len() + b.len());
    let mut pieces = Vec::new();
    for p in &a {
        second.place(second.root, p, &mut pieces);
    }
    let kept: [Place; 2] = match join {
        Join::Union => [Place::Outside, Place::Same],
        Join::Subtract => [Place::Outside, Place::Opposite],
        Join::Common => [Place::Inside, Place::Same],
    };
    out.extend(pieces.drain(..).filter(|(_, at)| kept.contains(at)).map(|(p, _)| p));
    for p in &b {
        first.place(first.root, p, &mut pieces);
    }
    let kept = if join == Join::Union { Place::Outside } else { Place::Inside };
    b.clear();
    b.extend(pieces.into_iter().filter(|(_, at)| *at == kept).map(|(p, _)| p));
    if join == Join::Subtract {
        b.iter_mut().for_each(Polygon::flip);
    }
    out.append(&mut b);
    if out.len() > POLYGONS {
        return Err("the shape is too complicated: joining and cutting made too many faces".into());
    }
    Ok(out)
}

/// Moves corners that are meant to be one point together and gives a polygon a corner wherever a neighbour has one in the
/// middle of its side. Otherwise the picture has pinholes along such a side.
pub(super) fn seal(polygons: &mut [Polygon]) {
    const SAME: f64 = 1e-4;
    let mut points: Vec<DVec3> = Vec::new();
    let mut grid: HashMap<[i64; 3], Vec<u32>> = HashMap::new();
    let cell = |p: DVec3| (p / (SAME * 4.0)).floor().as_i64vec3().to_array();
    let mut index = |p: DVec3| -> u32 {
        let [x, y, z] = cell(p);
        for (dx, dy, dz) in (-1..=1).flat_map(|x| (-1..=1).flat_map(move |y| (-1..=1).map(move |z| (x, y, z)))) {
            for &i in grid.get(&[x + dx, y + dy, z + dz]).into_iter().flatten() {
                if points[i as usize].distance_squared(p) < SAME * SAME {
                    return i;
                }
            }
        }
        let i = points.len() as u32;
        points.push(p);
        grid.entry([x, y, z]).or_default().push(i);
        i
    };
    let mut loops: Vec<Vec<u32>> = polygons.iter().map(|p| p.corners.iter().map(|c| index(c.at)).collect()).collect();
    // Points in the order of x: only the ones between the ends of a side can lie on it.
    let mut order: Vec<u32> = (0..points.len() as u32).collect();
    order.sort_by(|a, b| points[*a as usize].x.total_cmp(&points[*b as usize].x));
    for (polygon, ids) in polygons.iter_mut().zip(&mut loops) {
        let mut corners = Vec::with_capacity(ids.len());
        for i in 0..ids.len() {
            let j = (i + 1) % ids.len();
            let (ia, ib) = (ids[i], ids[j]);
            if ia == ib {
                continue;
            }
            let (a, b) = (points[ia as usize], points[ib as usize]);
            let (from, to) = (polygon.corners[i], polygon.corners[j]);
            corners.push(Corner { at: a, ..from });
            let (lo, hi) = (a.min(b) - SAME, a.max(b) + SAME);
            let first = order.partition_point(|p| points[*p as usize].x < lo.x);
            let (side, length) = (b - a, a.distance(b));
            let mut between: Vec<(f64, DVec3)> = order[first..]
                .iter()
                .take_while(|p| points[**p as usize].x <= hi.x)
                .filter(|p| **p != ia && **p != ib)
                .map(|p| points[*p as usize])
                .filter(|p| p.cmpge(lo).all() && p.cmple(hi).all())
                .filter_map(|p| {
                    let t = (p - a).dot(side) / (length * length);
                    ((0.0..=1.0).contains(&t) && (a + side * t).distance_squared(p) < SAME * SAME).then_some((t, p))
                })
                .collect();
            between.sort_by(|a, b| a.0.total_cmp(&b.0));
            corners.extend(between.into_iter().map(|(t, at)| Corner { at, ..from.between(&to, t) }));
        }
        polygon.corners = corners;
    }
}

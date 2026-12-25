//! The points and faces of a solid, how they are written to a file, and the operations that change them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;
use std::ops::Deref;
use std::sync::Arc;

use glam::DVec3;
use spark_reflect::{FieldType, ReflectError, ReflectField, Value};

use super::csg::{Corner, Polygon};
use super::flat;
use crate::{Aabb, Mat4, Vec2, Vec3};

pub const MAX_POINTS: usize = 20_000;
pub const MAX_FACES: usize = 20_000;
/// Corners one face may have.
pub const MAX_CORNERS: usize = 256;
/// Points farther out than this are refused, in metres.
const FAR: f32 = 1e5;
/// Points closer than this become one.
const SAME: f32 = 1e-4;

/// A flat side of a solid.
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    /// Numbers of its points, counter-clockwise when looked at from outside.
    pub corners: Vec<u32>,
    /// 0 = the material of the object, 1 = the first one of the list `paints` and so on.
    pub paint: u32,
    /// Moves the texture, in metres.
    pub shift: Vec2,
    /// Turns the texture, in degrees.
    pub turn: f32,
    /// Size of the texture against the other faces.
    pub scale: Vec2,
}

impl Face {
    pub fn new(corners: Vec<u32>) -> Self {
        Self { corners, paint: 0, shift: Vec2::ZERO, turn: 0.0, scale: Vec2::ONE }
    }

    fn like(&self, corners: Vec<u32>) -> Self {
        Self { corners, ..self.clone() }
    }
}

/// A body made of flat faces.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SolidShape {
    pub points: Vec<Vec3>,
    pub faces: Vec<Face>,
}

/// A shape that is cheap to copy and to compare with itself.
#[derive(Clone, Debug, Default)]
pub struct SharedShape(pub Arc<SolidShape>);

impl PartialEq for SharedShape {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl Deref for SharedShape {
    type Target = SolidShape;
    fn deref(&self) -> &SolidShape {
        &self.0
    }
}

impl From<SolidShape> for SharedShape {
    fn from(shape: SolidShape) -> Self {
        Self(Arc::new(shape))
    }
}

impl ReflectField for SharedShape {
    const FIELD_TYPE: FieldType = FieldType::List(&FieldType::Str);

    fn to_val(&self) -> Value {
        Value::List(self.encode().into_iter().map(Value::Str).collect())
    }

    fn from_val(v: &Value) -> Result<Self, ReflectError> {
        let lines = <Vec<String> as ReflectField>::from_val(v)?;
        SolidShape::decode(&lines).map(Self::from).map_err(|reason| ReflectError::Invalid { path: String::new(), reason })
    }
}

fn d(p: Vec3) -> DVec3 {
    p.as_dvec3()
}

/// Sides of the picked faces that have no other picked face next to them, in the direction of their face.
fn border(faces: &[Face], picked: &BTreeSet<usize>) -> Vec<(u32, u32, usize)> {
    let sides = || picked.iter().flat_map(|&f| sides(&faces[f].corners).map(move |(a, b)| (a, b, f)));
    let all: BTreeSet<(u32, u32)> = sides().map(|(a, b, _)| (a, b)).collect();
    sides().filter(|(a, b, _)| !all.contains(&(*b, *a))).collect()
}

fn sides(corners: &[u32]) -> impl Iterator<Item = (u32, u32)> + '_ {
    corners.iter().enumerate().map(|(i, a)| (*a, corners[(i + 1) % corners.len()]))
}

impl SolidShape {
    /// One text per point (`p x y z`) and per face (`f 0 1 2 3`, then what differs from a plain face).
    pub fn encode(&self) -> Vec<String> {
        let point = |p: &Vec3| format!("p {} {} {}", p.x, p.y, p.z);
        let face = |f: &Face| {
            let mut s = "f".to_string();
            for c in &f.corners {
                let _ = write!(s, " {c}");
            }
            if f.paint != 0 {
                let _ = write!(s, " paint={}", f.paint);
            }
            if f.shift != Vec2::ZERO {
                let _ = write!(s, " shift={},{}", f.shift.x, f.shift.y);
            }
            if f.turn != 0.0 {
                let _ = write!(s, " turn={}", f.turn);
            }
            if f.scale != Vec2::ONE {
                let _ = write!(s, " scale={},{}", f.scale.x, f.scale.y);
            }
            s
        };
        self.points.iter().map(point).chain(self.faces.iter().map(face)).collect()
    }

    pub fn decode<S: AsRef<str>>(lines: &[S]) -> Result<Self, String> {
        let mut out = Self::default();
        for line in lines {
            let line = line.as_ref();
            let bad = || format!("'{line}' is not a line of a solid: write \"p x y z\" for a point and \"f 0 1 2 3\" for a face");
            let number = |s: &str| s.parse::<f32>().ok().filter(|v| v.is_finite()).ok_or_else(bad);
            let pair = |s: &str| {
                let (x, y) = s.split_once(',').ok_or_else(bad)?;
                Ok::<_, String>(Vec2::new(number(x)?, number(y)?))
            };
            let mut words = line.split_ascii_whitespace();
            match words.next() {
                Some("p") => {
                    let v = words.map(number).collect::<Result<Vec<_>, _>>()?;
                    let [x, y, z] = v[..] else { return Err(bad()) };
                    out.points.push(Vec3::new(x, y, z));
                }
                Some("f") => {
                    let mut face = Face::new(Vec::new());
                    for word in words {
                        match word.split_once('=') {
                            None => face.corners.push(word.parse().map_err(|_| bad())?),
                            Some(("paint", v)) => face.paint = v.parse().map_err(|_| bad())?,
                            Some(("shift", v)) => face.shift = pair(v)?,
                            Some(("turn", v)) => face.turn = number(v)?,
                            Some(("scale", v)) => face.scale = pair(v)?,
                            Some(_) => return Err(bad()),
                        }
                    }
                    out.faces.push(face);
                }
                None => {}
                Some(_) => return Err(bad()),
            }
        }
        out.check()?;
        Ok(out)
    }

    /// Why the shape cannot be used.
    pub fn check(&self) -> Result<(), String> {
        if self.points.len() > MAX_POINTS || self.faces.len() > MAX_FACES {
            return Err(format!("a solid has at most {MAX_POINTS} points and {MAX_FACES} faces"));
        }
        if let Some(p) = self.points.iter().find(|p| !p.is_finite() || p.abs().max_element() > FAR) {
            return Err(format!("the point {p} is too far away"));
        }
        for (i, f) in self.faces.iter().enumerate() {
            if !(3..=MAX_CORNERS).contains(&f.corners.len()) {
                return Err(format!("face {i} has {} corners: 3 to {MAX_CORNERS} are possible", f.corners.len()));
            }
            if let Some(c) = f.corners.iter().find(|c| **c as usize >= self.points.len()) {
                return Err(format!("face {i} uses the point {c}, there are {}", self.points.len()));
            }
            if sides(&f.corners).any(|(a, b)| a == b) {
                return Err(format!("face {i} has the same point twice in a row"));
            }
        }
        Ok(())
    }

    pub fn bounds(&self) -> Aabb {
        self.points.iter().fold(Aabb::EMPTY, |b, p| b.union(&Aabb::new(*p, *p)))
    }

    /// Whether every side has a neighbour, so that there is an inside.
    pub fn is_closed(&self) -> bool {
        let mut count: HashMap<(u32, u32), i32> = HashMap::new();
        for (a, b) in self.faces.iter().flat_map(|f| sides(&f.corners)) {
            *count.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
        }
        !self.faces.is_empty() && count.values().all(|n| *n == 0)
    }

    pub fn corners(&self, face: usize) -> impl Iterator<Item = Vec3> + '_ {
        self.faces[face].corners.iter().map(|c| self.points[*c as usize])
    }

    /// Direction a face looks in, zero for one without an area.
    pub fn normal(&self, face: usize) -> Vec3 {
        self.area(face).normalize_or_zero().as_vec3()
    }

    fn area(&self, face: usize) -> DVec3 {
        let corners = &self.faces[face].corners;
        let first = d(self.points[corners[0] as usize]);
        sides(corners).fold(DVec3::ZERO, |n, (a, b)| n + (d(self.points[a as usize]) - first).cross(d(self.points[b as usize]) - first))
    }

    pub fn center(&self, face: usize) -> Vec3 {
        let n = self.faces[face].corners.len() as f32;
        self.corners(face).sum::<Vec3>() / n
    }

    /// Triangles of a face, as numbers of points.
    pub fn triangles(&self, face: usize) -> Vec<[u32; 3]> {
        let corners = &self.faces[face].corners;
        let points: Vec<DVec3> = self.corners(face).map(d).collect();
        flat::triangles(&points, self.area(face).normalize_or(DVec3::Y)).iter().map(|t| t.map(|i| corners[i as usize])).collect()
    }

    /// The nearest face a ray meets from outside, and how far away.
    pub fn raycast(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<(usize, f32)> {
        let mut best: Option<(usize, f32)> = None;
        for face in 0..self.faces.len() {
            if self.normal(face).dot(dir) >= 0.0 {
                continue;
            }
            for t in self.triangles(face) {
                let [a, b, c] = t.map(|i| self.points[i as usize]);
                if let Some(t) = crate::pick::ray_tri(origin, dir, a, b, c)
                    && t < best.map_or(max, |b| b.1)
                {
                    best = Some((face, t));
                }
            }
        }
        best
    }

    /// Directions of the texture on a face: they follow the axis the face looks along most, without stretching on slopes.
    pub fn texture_axes(normal: Vec3) -> (Vec3, Vec3) {
        let a = normal.abs();
        let right = if a.y >= a.x && a.y >= a.z {
            Vec3::X
        } else if a.x >= a.z {
            Vec3::NEG_Z * normal.x.signum()
        } else {
            Vec3::X * normal.z.signum()
        };
        let u = (right - normal * right.dot(normal)).normalize_or(right);
        (u, normal.cross(u))
    }

    fn uv(&self, face: usize, normal: Vec3, tile: f32) -> impl Fn(Vec3) -> Vec2 + use<> {
        let (u, v) = Self::texture_axes(normal);
        let f = &self.faces[face];
        let (turn, shift, scale) = (Vec2::from_angle(f.turn.to_radians()), f.shift, f.scale);
        let size = move |s: f32| if s.abs() < 1e-3 { 1.0 } else { s } * tile;
        move |p| {
            let at = turn.rotate(Vec2::new(p.dot(u), p.dot(v))) + shift;
            Vec2::new(at.x / size(scale.x), -at.y / size(scale.y))
        }
    }

    /// Flat convex pieces of all faces. `smooth` is the angle in degrees up to which neighbours are shaded as one surface,
    /// `tile` the metres one repeat of a texture covers.
    pub(super) fn polygons(&self, smooth: f32, tile: f32) -> Vec<Polygon> {
        let normals: Vec<DVec3> = (0..self.faces.len()).map(|f| self.area(f)).collect();
        let mut around: Vec<Vec<usize>> = vec![Vec::new(); if smooth > 0.0 { self.points.len() } else { 0 }];
        if smooth > 0.0 {
            for (i, f) in self.faces.iter().enumerate() {
                f.corners.iter().for_each(|c| around[*c as usize].push(i));
            }
        }
        let limit = f64::from(smooth.clamp(0.0, 180.0)).to_radians().cos() - 1e-6;
        let mut out = Vec::with_capacity(self.faces.len());
        for (i, f) in self.faces.iter().enumerate() {
            let Some(normal) = normals[i].try_normalize() else { continue };
            let uv = self.uv(i, normal.as_vec3(), tile);
            let corner = |c: u32, flat: DVec3| {
                let p = self.points[c as usize];
                let shaded = around.get(c as usize).map(|list| {
                    let near = list.iter().filter(|n| normals[**n].normalize_or_zero().dot(normal) >= limit);
                    near.map(|n| normals[*n]).sum::<DVec3>()
                });
                Corner { at: d(p), normal: shaded.unwrap_or(flat).normalize_or(flat).as_vec3(), uv: uv(p) }
            };
            let points: Vec<DVec3> = self.corners(i).map(d).collect();
            let n = points.len();
            let even = points.iter().all(|p| (*p - points[0]).dot(normal).abs() < 1e-5);
            let convex =
                (0..n).all(|k| (points[(k + 1) % n] - points[k]).cross(points[(k + 2) % n] - points[(k + 1) % n]).dot(normal) >= 0.0);
            if even && (n == 3 || convex) {
                out.extend(Polygon::new(f.corners.iter().map(|c| corner(*c, normal)).collect(), f.paint, Some(i as u32)));
                continue;
            }
            for t in flat::triangles(&points, normal) {
                let [a, b, c] = t.map(|i| points[i as usize]);
                let flat = if even { normal } else { (b - a).cross(c - a).normalize_or(normal) };
                out.extend(Polygon::new(t.map(|k| corner(f.corners[k as usize], flat)).to_vec(), f.paint, Some(i as u32)));
            }
        }
        out
    }

    fn known(&self, faces: &[usize]) -> Result<BTreeSet<usize>, String> {
        if faces.is_empty() {
            return Err("no face is chosen".into());
        }
        match faces.iter().find(|f| **f >= self.faces.len()) {
            Some(f) => Err(format!("there is no face {f}: the solid has {}", self.faces.len())),
            None => Ok(faces.iter().copied().collect()),
        }
    }

    /// Points of the faces, each one once.
    pub fn points_of(&self, faces: &[usize]) -> Vec<u32> {
        let all: BTreeSet<u32> = faces.iter().filter_map(|f| self.faces.get(*f)).flat_map(|f| f.corners.iter().copied()).collect();
        all.into_iter().collect()
    }

    /// Moves points.
    pub fn move_points(&mut self, points: &[u32], by: Vec3) {
        for p in points {
            if let Some(p) = self.points.get_mut(*p as usize) {
                *p += by;
            }
        }
    }

    /// Moves faces in or out along the way they look together; neighbours follow.
    pub fn push(&mut self, faces: &[usize], distance: f32) -> Result<(), String> {
        let by = self.direction(faces)? * distance;
        self.move_points(&self.points_of(faces), by);
        Ok(())
    }

    /// The way the faces look together.
    pub fn direction(&self, faces: &[usize]) -> Result<Vec3, String> {
        let picked = self.known(faces)?;
        let sum: DVec3 = picked.iter().map(|f| self.area(*f)).sum();
        sum.try_normalize().map(DVec3::as_vec3).ok_or_else(|| "the faces look in opposite directions".into())
    }

    /// Pulls faces out of the solid with new sides around them.
    pub fn extrude(&mut self, faces: &[usize], distance: f32) -> Result<(), String> {
        let by = self.direction(faces)? * distance;
        self.extrude_by(faces, by)
    }

    /// Like [`Self::extrude`] in any direction.
    pub fn extrude_by(&mut self, faces: &[usize], by: Vec3) -> Result<(), String> {
        let picked = self.known(faces)?;
        let border = border(&self.faces, &picked);
        let moved: BTreeMap<u32, u32> =
            self.points_of(faces).into_iter().enumerate().map(|(i, p)| (p, (self.points.len() + i) as u32)).collect();
        for p in moved.keys() {
            self.points.push(self.points[*p as usize] + by);
        }
        for (a, b, f) in border {
            let side = Face { shift: Vec2::ZERO, turn: 0.0, ..self.faces[f].like(vec![a, b, moved[&b], moved[&a]]) };
            self.faces.push(side);
        }
        for f in picked {
            self.faces[f].corners.iter_mut().for_each(|c| *c = moved[c]);
        }
        self.tidy();
        self.check()
    }

    /// Draws a smaller copy of every face inside of it and joins the two with a frame. The face keeps its number.
    pub fn inset(&mut self, faces: &[usize], amount: f32) -> Result<(), String> {
        for f in self.known(faces)? {
            let normal = self.area(f).normalize_or_zero();
            let points: Vec<DVec3> = self.corners(f).map(d).collect();
            let n = points.len();
            let inward = |i: usize| normal.cross(points[(i + 1) % n] - points[i]).normalize_or_zero();
            let mut inner = Vec::with_capacity(n);
            for (i, point) in points.iter().enumerate() {
                let (a, b) = (inward((i + n - 1) % n), inward(i));
                // Moves away from both sides by the same amount.
                let by = (a + b) / (1.0 + a.dot(b)).max(0.05);
                inner.push(*point + by * f64::from(amount));
            }
            let turned = (0..n).any(|i| (inner[(i + 1) % n] - inner[i]).dot(points[(i + 1) % n] - points[i]) <= 1e-9);
            if turned {
                return Err("the frame is wider than the face".into());
            }
            let first = self.points.len() as u32;
            self.points.extend(inner.iter().map(|p| p.as_vec3()));
            let outer = self.faces[f].corners.clone();
            for i in 0..n as u32 {
                let j = (i + 1) % n as u32;
                let frame = self.faces[f].like(vec![outer[i as usize], outer[j as usize], first + j, first + i]);
                self.faces.push(frame);
            }
            self.faces[f].corners = (first..first + n as u32).collect();
        }
        self.check()
    }

    pub fn delete(&mut self, faces: &[usize]) -> Result<(), String> {
        let picked = self.known(faces)?;
        let mut i = 0;
        self.faces.retain(|_| {
            i += 1;
            !picked.contains(&(i - 1))
        });
        self.tidy();
        Ok(())
    }

    /// Turns the solid inside out: a box becomes a room.
    pub fn flip(&mut self) {
        self.faces.iter_mut().for_each(|f| f.corners.reverse());
    }

    /// Closes holes with a face each. Returns how many there were.
    pub fn fill(&mut self) -> usize {
        let all: BTreeSet<usize> = (0..self.faces.len()).collect();
        let open = border(&self.faces, &all);
        self.cap(open)
    }

    fn cap(&mut self, open: Vec<(u32, u32, usize)>) -> usize {
        // A lid runs along the open sides the other way round.
        let mut next: BTreeMap<u32, Vec<(u32, usize)>> = BTreeMap::new();
        for (a, b, f) in open {
            next.entry(b).or_default().push((a, f));
        }
        let mut made = 0;
        while let Some(&start) = next.keys().next() {
            let mut lid = vec![start];
            let mut at = start;
            let mut like = 0;
            while let Some(ways) = next.get_mut(&at) {
                let (to, f) = ways.pop().unwrap_or((start, like));
                if ways.is_empty() {
                    next.remove(&at);
                }
                like = f;
                at = to;
                if at == start {
                    break;
                }
                lid.push(at);
            }
            if at == start && (3..=MAX_CORNERS).contains(&lid.len()) {
                let face = Face { shift: Vec2::ZERO, turn: 0.0, scale: Vec2::ONE, ..self.faces[like].like(lid) };
                self.faces.push(face);
                made += 1;
            }
        }
        made
    }

    /// Draws a line around the solid where a plane goes through it: new points and shorter faces, the same form.
    pub fn split(&mut self, point: Vec3, normal: Vec3) -> Result<(), String> {
        let normal = d(normal).try_normalize().ok_or("the plane has no direction")?;
        let offset = d(point).dot(normal);
        let far = |p: Vec3| d(p).dot(normal) - offset;
        const NEAR: f64 = 1e-5;
        let mut made: HashMap<(u32, u32), u32> = HashMap::new();
        let side = |points: &[Vec3], i: u32| {
            let v = far(points[i as usize]);
            if v > NEAR {
                1
            } else if v < -NEAR {
                -1
            } else {
                0
            }
        };
        // Every side that goes through the plane gets a point there; both faces at the side share it.
        for f in 0..self.faces.len() {
            let mut corners = Vec::with_capacity(self.faces[f].corners.len() + 2);
            for (a, b) in sides(&self.faces[f].corners.clone()) {
                corners.push(a);
                if side(&self.points, a) * side(&self.points, b) < 0 {
                    let key = (a.min(b), a.max(b));
                    let points = &mut self.points;
                    corners.push(*made.entry(key).or_insert_with(|| {
                        let (p, q) = (points[key.0 as usize], points[key.1 as usize]);
                        let (from, to) = (far(p), far(q));
                        points.push(d(p).lerp(d(q), from / (from - to)).as_vec3());
                        points.len() as u32 - 1
                    }));
                }
            }
            self.faces[f].corners = corners;
        }
        for f in 0..self.faces.len() {
            let along = self.area(f).cross(normal);
            let mut work = vec![self.faces[f].corners.clone()];
            let mut done: Vec<Vec<u32>> = Vec::new();
            while let Some(corners) = work.pop() {
                match self.chord(&corners, along, &side) {
                    Some((i, j)) => {
                        let (i, j) = (i.min(j), i.max(j));
                        let outer: Vec<u32> = corners[j..].iter().chain(&corners[..=i]).copied().collect();
                        work.push(corners[i..=j].to_vec());
                        work.push(outer);
                    }
                    None => done.push(corners),
                }
            }
            let mut done = done.into_iter();
            if let Some(first) = done.next() {
                self.faces[f].corners = first;
            }
            for corners in done {
                let face = self.faces[f].like(corners);
                self.faces.push(face);
            }
        }
        self.check()
    }

    /// Two corners in the plane between which a face is to be split: the first pair along the line with the face between.
    fn chord(&self, corners: &[u32], along: DVec3, side: &impl Fn(&[Vec3], u32) -> i32) -> Option<(usize, usize)> {
        let n = corners.len();
        let at = |i: usize| side(&self.points, corners[i % n]);
        let mut both = [false; 2];
        corners.iter().for_each(|c| match side(&self.points, *c) {
            1 => both[0] = true,
            -1 => both[1] = true,
            _ => {}
        });
        if both != [true, true] {
            return None;
        }
        // Corners where the outline goes from one side of the plane to the other.
        let mut crossings: Vec<(f64, usize)> = Vec::new();
        for (i, corner) in corners.iter().enumerate() {
            if at(i) != 0 {
                continue;
            }
            let before = (1..n).map(|k| at(i + n - k)).find(|s| *s != 0).unwrap_or(0);
            let after = (1..n).map(|k| at(i + k)).find(|s| *s != 0).unwrap_or(0);
            // Of several corners in a row that lie in the plane, the last one counts.
            if before * after < 0 && at(i + 1) != 0 {
                crossings.push((d(self.points[*corner as usize]).dot(along), i));
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (a, b) = (crossings.first()?.1, crossings.get(1)?.1);
        let gap = a.abs_diff(b);
        (gap > 1 && gap < n - 1).then_some((a, b))
    }

    /// Cuts off what is in front of a plane and closes the cut.
    pub fn slice(&mut self, point: Vec3, normal: Vec3) -> Result<(), String> {
        let before = self.clone();
        self.split(point, normal)?;
        let n = normal.normalize_or_zero();
        let all: BTreeSet<usize> = (0..self.faces.len()).collect();
        let open: BTreeSet<(u32, u32)> = border(&self.faces, &all).into_iter().map(|(a, b, _)| (a, b)).collect();
        let kept: Vec<bool> = (0..self.faces.len())
            .map(|f| {
                let far = self.corners(f).map(|p| (p - point).dot(n)).fold(0.0f32, |a, b| if b.abs() > a.abs() { b } else { a });
                far < -1e-5
            })
            .collect();
        let mut i = 0;
        self.faces.retain(|_| {
            i += 1;
            kept[i - 1]
        });
        if self.faces.is_empty() {
            *self = before;
            return Err("nothing would be left of the solid".into());
        }
        let all: BTreeSet<usize> = (0..self.faces.len()).collect();
        let cut = border(&self.faces, &all).into_iter().filter(|(a, b, _)| !open.contains(&(*a, *b))).collect();
        self.cap(cut);
        self.tidy();
        self.check()
    }

    /// Makes the solid a shell: the outside stays, the inside is empty.
    pub fn hollow(&mut self, wall: f32) -> Result<(), String> {
        if !self.is_closed() {
            return Err("only a closed solid can be hollowed: close its holes first".into());
        }
        let mut inner = self.clone();
        let mut around: Vec<Vec<DVec3>> = vec![Vec::new(); self.points.len()];
        for f in 0..self.faces.len() {
            let n = self.area(f).normalize_or_zero();
            for c in &self.faces[f].corners {
                let list = &mut around[*c as usize];
                if n != DVec3::ZERO && list.iter().all(|m| m.dot(n) < 1.0 - 1e-6) {
                    list.push(n);
                }
            }
        }
        for (p, normals) in inner.points.iter_mut().zip(&around) {
            // The shift that takes the point away from every face around it by the thickness of the wall.
            let mut by = DVec3::ZERO;
            for _ in 0..200 {
                let mut worst = 0.0f64;
                for n in normals {
                    let miss = f64::from(wall) + by.dot(*n);
                    worst = worst.max(miss.abs());
                    by -= *n * miss;
                }
                if worst < 1e-6 {
                    break;
                }
            }
            *p += by.as_vec3();
        }
        let flat = (0..self.faces.len()).any(|f| inner.area(f).dot(self.area(f)) <= 0.0);
        if flat || wall <= 0.0 {
            return Err("the wall is too thick: there is no room inside".into());
        }
        inner.flip();
        let first = self.points.len() as u32;
        self.points.append(&mut inner.points);
        self.faces.extend(inner.faces.into_iter().map(|mut f| {
            f.corners.iter_mut().for_each(|c| *c += first);
            f
        }));
        self.check()
    }

    /// Moves, turns and scales the points.
    pub fn transform(&mut self, m: &Mat4) {
        self.points.iter_mut().for_each(|p| *p = m.transform_point3(*p));
        if m.determinant() < 0.0 {
            self.flip();
        }
    }

    /// Adds the points and faces of another shape. They do not cut each other.
    pub fn append(&mut self, other: &Self) {
        let first = self.points.len() as u32;
        self.points.extend(&other.points);
        self.faces.extend(other.faces.iter().map(|f| f.like(f.corners.iter().map(|c| c + first).collect())));
    }

    /// Joins points at one place, removes unused ones and faces that shrank to a line.
    pub fn tidy(&mut self) {
        let cell = |p: Vec3| (p / SAME).round().as_ivec3();
        let mut seen: HashMap<glam::IVec3, u32> = HashMap::new();
        let mut to = Vec::with_capacity(self.points.len());
        for (i, p) in self.points.iter().enumerate() {
            to.push(*seen.entry(cell(*p)).or_insert(i as u32));
        }
        for f in &mut self.faces {
            f.corners.iter_mut().for_each(|c| *c = to[*c as usize]);
            f.corners.dedup();
            while f.corners.len() > 1 && f.corners.first() == f.corners.last() {
                f.corners.pop();
            }
        }
        self.faces.retain(|f| f.corners.len() >= 3);
        let mut number = vec![u32::MAX; self.points.len()];
        let mut points = Vec::new();
        for c in self.faces.iter_mut().flat_map(|f| &mut f.corners) {
            let n = &mut number[*c as usize];
            if *n == u32::MAX {
                *n = points.len() as u32;
                points.push(self.points[*c as usize]);
            }
            *c = *n;
        }
        self.points = points;
    }
}

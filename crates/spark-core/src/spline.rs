//! Splines and paths: `Spline`, `path.follow` and `Mesh.extrude`.
//!
//! A [`Spline`] is a list of points joined by a smooth curve. `kind = "catmull"` uses Catmull-Rom segments; `kind =
//! "bezier"` converts the same points into cubic Bezier control points, so both pass through every authored point and
//! differ only in their curvature. `point(t)` samples the curve at a normalized parameter (0..1; a closed curve wraps),
//! while [`Spline::at_distance`] samples by arc length: equal steps of `d` give equal distances along the curve, which is
//! what a follower at a constant speed needs. Everything is deterministic: fixed sample counts, no clock and no random
//! source.
//!
//! [`Spline::extrude`] turns a spline and a 2D cross-section into a static mesh: a road from a two-point profile, a pipe
//! from a closed circle. [`PathFollowers`] (the `path.follow` API) moves objects along a spline in the fixed simulation
//! phase.

use glam::{Quat, Vec2, Vec3};
use spark_reflect::{Reflect, ReflectEnum};

use crate::mesh::{MeshData, Vertex};
use crate::scene::{ObjectId, Scene};
use crate::world::World;

/// Fewer than two points is not a curve.
pub const MIN_POINTS: usize = 2;
/// Samples per segment for arc length and closest-point queries. Sixteen is smooth at gameplay scale and keeps a
/// hundred-point road cheap; a longer constant-speed segment still maxes out at a few millimetres of chord error.
pub const ARC_SAMPLES_PER_SPAN: usize = 16;
/// A curve shorter than this has no useful direction: followers stop instead of dividing by it.
pub const MIN_LENGTH: f32 = 1e-5;
/// Refinement steps around the best coarse sample in [`Spline::closest`]: enough for sub-millimetre accuracy.
const CLOSEST_REFINE_STEPS: usize = 16;
/// A two-point profile is a flat strip (a road); three or more points form a closed loop (a pipe).
pub const MIN_PROFILE_POINTS: usize = 2;
/// More cross-section points than this make a pipe nobody can see, and the vertex count grows with it.
pub const MAX_PROFILE_POINTS: usize = 256;
/// Rings generated per segment by `extrude`: eight is smooth at arm's length without exploding a long road.
pub const EXTRUDE_SAMPLES_PER_SPAN: usize = 8;
/// Hard cap on generated rings, so a huge spline cannot allocate without bound.
pub const MAX_EXTRUDE_RINGS: usize = 1024;
/// Below this length a tangent is treated as degenerate.
const MIN_TANGENT: f32 = 1e-8;
/// A tangent this close to the reference up would make the cross product unstable: use Z instead.
const UP_ALIGNED: f32 = 0.99;

/// How the spans between points are interpolated. Both kinds pass through every point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ReflectEnum)]
pub enum SplineKind {
    /// Catmull-Rom: each point pulls the curve through it, continuous tangent.
    #[default]
    #[reflect(name = "catmull")]
    Catmull,
    /// Cubic Bezier: the same points with Catmull-Rom-derived handles.
    #[reflect(name = "bezier")]
    Bezier,
}

impl SplineKind {
    /// Parses the file and Luau spelling.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "catmull" | "catmull_rom" | "catmull-rom" => Some(Self::Catmull),
            "bezier" | "bézier" => Some(Self::Bezier),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Catmull => "catmull",
            Self::Bezier => "bezier",
        }
    }
}

/// The nearest point on a spline to a query point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Closest {
    /// Normalized parameter (`0..1`; a closed spline wraps, so every `t` is valid).
    pub t: f32,
    /// The point on the curve.
    pub point: Vec3,
    /// Distance from the query point, in metres.
    pub distance: f32,
}

/// A smooth curve through `points`.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct Spline {
    /// Points the curve passes through.
    pub points: Vec<Vec3>,
    /// Joins the last point back to the first.
    pub closed: bool,
    /// Interpolation between points.
    pub kind: SplineKind,
}

impl Default for Spline {
    fn default() -> Self {
        Self::new(vec![Vec3::ZERO, Vec3::X], false, SplineKind::Catmull)
    }
}

impl Spline {
    /// A curve through `points`. Non-finite points are dropped; a curve with fewer than [`MIN_POINTS`] points is empty
    /// (`length` is 0 and every sample is the first point or the origin).
    pub fn new(points: Vec<Vec3>, closed: bool, kind: SplineKind) -> Self {
        let points = points.into_iter().filter(|p| p.is_finite()).collect();
        Self { points, closed, kind }
    }

    /// Number of spans (segments). A closed spline has one more than an open one with the same points.
    pub fn spans(&self) -> usize {
        let n = self.points.len();
        if n < MIN_POINTS {
            0
        } else if self.closed {
            n
        } else {
            n - 1
        }
    }

    /// The curve's total arc length, in metres.
    pub fn length(&self) -> f32 {
        let spans = self.spans();
        if spans == 0 {
            return 0.0;
        }
        let step = 1.0 / ARC_SAMPLES_PER_SPAN as f32;
        let mut total = 0.0;
        for span in 0..spans {
            let mut previous = self.span_point(span, 0.0);
            for sample in 1..=ARC_SAMPLES_PER_SPAN {
                let point = self.span_point(span, sample as f32 * step);
                let distance = previous.distance(point);
                if distance.is_finite() {
                    total += distance;
                }
                previous = point;
            }
        }
        if total.is_finite() { total } else { 0.0 }
    }

    /// The point at normalized parameter `t`. An open curve clamps `t` to `0..1`; a closed one wraps.
    pub fn point(&self, t: f32) -> Vec3 {
        if self.spans() == 0 {
            return self.points.first().copied().unwrap_or(Vec3::ZERO);
        }
        let (span, u) = self.locate(t);
        self.span_point(span, u)
    }

    /// The (unnormalized) direction of the curve at `t`. Zero for an empty curve.
    pub fn tangent(&self, t: f32) -> Vec3 {
        if self.spans() == 0 {
            return Vec3::ZERO;
        }
        let (span, u) = self.locate(t);
        let derivative = self.span_derivative(span, u) * self.spans() as f32;
        if derivative.is_finite() { derivative } else { Vec3::ZERO }
    }

    /// The point `distance` metres along the curve. For a closed curve it wraps; for an open one it clamps to the ends.
    pub fn at_distance(&self, distance: f32) -> Vec3 {
        self.at_distance_with_tangent(distance).0
    }

    /// The point and the unit tangent `distance` metres along the curve (constant speed).
    pub fn at_distance_with_tangent(&self, distance: f32) -> (Vec3, Vec3) {
        let spans = self.spans();
        if spans == 0 {
            return (self.points.first().copied().unwrap_or(Vec3::ZERO), Vec3::ZERO);
        }
        let total = self.length();
        if !total.is_finite() || total <= MIN_LENGTH {
            return (self.points[0], Vec3::ZERO);
        }
        let target =
            if distance.is_finite() { if self.closed { distance.rem_euclid(total) } else { distance.clamp(0.0, total) } } else { 0.0 };
        let step = 1.0 / ARC_SAMPLES_PER_SPAN as f32;
        let mut walked = 0.0;
        for span in 0..spans {
            let mut previous = self.span_point(span, 0.0);
            for sample in 1..=ARC_SAMPLES_PER_SPAN {
                let u = sample as f32 * step;
                let point = self.span_point(span, u);
                let segment = previous.distance(point);
                if segment > 0.0 && walked + segment >= target {
                    let f = ((target - walked) / segment).clamp(0.0, 1.0);
                    let at = previous.lerp(point, f);
                    let du = step * (sample as f32 - 1.0 + f);
                    let tangent = self.span_derivative(span, du).normalize_or_zero();
                    return (at, tangent);
                }
                walked += segment;
                previous = point;
            }
        }
        // The very end: for an open curve that is the last point, for a closed one it is the seam (the first point).
        let (span, u) = self.locate(1.0);
        let point = self.span_point(span, u);
        (point, self.span_derivative(span, u).normalize_or_zero())
    }

    /// The closest point on the curve to `query`.
    pub fn closest(&self, query: Vec3) -> Closest {
        if self.spans() == 0 || !query.is_finite() {
            let point = self.points.first().copied().unwrap_or(Vec3::ZERO);
            return Closest { t: 0.0, point, distance: point.distance(query) };
        }
        let step = 1.0 / ARC_SAMPLES_PER_SPAN as f32;
        let mut best_span = 0;
        let mut best_u = 0.0;
        let mut best = f32::INFINITY;
        let mut best_point = self.points[0];
        for span in 0..self.spans() {
            for sample in 0..=ARC_SAMPLES_PER_SPAN {
                let u = sample as f32 * step;
                let point = self.span_point(span, u);
                let distance = point.distance_squared(query);
                if distance < best {
                    best = distance;
                    best_span = span;
                    best_u = u;
                    best_point = point;
                }
            }
        }
        // Refine inside the winning span: ternary search on the squared distance.
        let (mut lo, mut hi) = ((best_u - step).max(0.0), (best_u + step).min(1.0));
        for _ in 0..CLOSEST_REFINE_STEPS {
            let third = (hi - lo) / 3.0;
            let (a, b) = (lo + third, hi - third);
            if self.span_point(best_span, a).distance_squared(query) <= self.span_point(best_span, b).distance_squared(query) {
                hi = b;
            } else {
                lo = a;
            }
        }
        let u = (lo + hi) * 0.5;
        let point = self.span_point(best_span, u);
        if point.distance_squared(query) < best {
            best_point = point;
            best_u = u;
        }
        let t = if self.closed {
            ((best_span as f32 + best_u) / self.spans() as f32).rem_euclid(1.0)
        } else {
            ((best_span as f32 + best_u) / self.spans() as f32).clamp(0.0, 1.0)
        };
        Closest { t, point: best_point, distance: best_point.distance(query) }
    }

    /// A static mesh swept along the curve. A two-point `profile` makes a flat strip (a road); three or more points
    /// form a closed cross-section (a pipe). Profile X is the curve's side, Y its up; UV `u` runs around the profile and
    /// `v` along the curve.
    pub fn extrude(&self, profile: &[Vec2]) -> MeshData {
        let spans = self.spans();
        let profile: Vec<Vec2> = profile.iter().copied().filter(|p| p.is_finite()).take(MAX_PROFILE_POINTS).collect();
        if spans == 0 || profile.len() < MIN_PROFILE_POINTS {
            return MeshData::default();
        }
        let steps = spans.saturating_mul(EXTRUDE_SAMPLES_PER_SPAN);
        let rings = if self.closed { steps } else { steps + 1 }.clamp(MIN_POINTS, MAX_EXTRUDE_RINGS);
        let edges = if profile.len() == MIN_PROFILE_POINTS { 1 } else { profile.len() };
        let closed_profile = profile.len() > MIN_PROFILE_POINTS;
        let mut u_at = Vec::with_capacity(profile.len());
        let mut perimeter = 0.0;
        for i in 0..profile.len() {
            if i > 0 {
                perimeter += profile[i - 1].distance(profile[i]);
            }
            u_at.push(if perimeter > 0.0 { 0.0 } else { i as f32 / (profile.len() - 1).max(1) as f32 });
        }
        if closed_profile {
            perimeter += profile[profile.len() - 1].distance(profile[0]);
        }
        if perimeter > 0.0 {
            let mut walked = 0.0;
            for (i, u) in u_at.iter_mut().enumerate() {
                *u = walked / perimeter;
                let next = (i + 1) % profile.len();
                if i + 1 < profile.len() {
                    walked += profile[i].distance(profile[next]);
                }
            }
        }
        let mut vertices = Vec::with_capacity(rings * profile.len());
        for ring in 0..rings {
            let t = if self.closed { ring as f32 / rings as f32 } else { ring as f32 / (rings - 1) as f32 };
            let (point, _tangent, side, up) = self.frame(t);
            for (j, p) in profile.iter().enumerate() {
                let position = point + side * p.x + up * p.y;
                vertices.push(Vertex::new(position, up, [u_at[j], t]));
            }
        }
        let mut indices = Vec::with_capacity(rings * edges * 6);
        for ring in 0..rings {
            let next_ring = if ring + 1 == rings { if self.closed { 0 } else { break } } else { ring + 1 };
            for edge in 0..edges {
                let j = edge;
                let j2 = (edge + 1) % profile.len();
                let a = (ring * profile.len() + j) as u32;
                let b = (ring * profile.len() + j2) as u32;
                let c = (next_ring * profile.len() + j2) as u32;
                let d = (next_ring * profile.len() + j) as u32;
                indices.extend([a, b, c, a, c, d]);
            }
        }
        let mut normals = vec![Vec3::ZERO; vertices.len()];
        for triangle in indices.as_chunks::<3>().0 {
            let (a, b, c) = (triangle[0] as usize, triangle[1] as usize, triangle[2] as usize);
            let normal = (Vec3::from_array(vertices[b].position) - Vec3::from_array(vertices[a].position))
                .cross(Vec3::from_array(vertices[c].position) - Vec3::from_array(vertices[a].position));
            if normal.is_finite() {
                normals[a] += normal;
                normals[b] += normal;
                normals[c] += normal;
            }
        }
        for (vertex, normal) in vertices.iter_mut().zip(normals) {
            vertex.normal = normal.normalize_or(Vec3::Y).to_array();
        }
        MeshData { vertices, indices, shape: crate::mesh::ShapeHint::Custom }
    }

    /// Frame at `t`: point, unit tangent, side and up. The up reference is world Y unless the curve is vertical there.
    pub fn frame(&self, t: f32) -> (Vec3, Vec3, Vec3, Vec3) {
        let point = self.point(t);
        let tangent = self.tangent(t).normalize_or(Vec3::Z);
        let (side, up) = self.frame_axes(tangent);
        (point, tangent, side, up)
    }

    fn frame_axes(&self, tangent: Vec3) -> (Vec3, Vec3) {
        let reference = if tangent.dot(Vec3::Y).abs() > UP_ALIGNED { Vec3::Z } else { Vec3::Y };
        let side = tangent.cross(reference).normalize_or(Vec3::X);
        let up = side.cross(tangent).normalize_or(Vec3::Y);
        (side, up)
    }

    fn vertex(&self, index: isize) -> Vec3 {
        let n = self.points.len();
        if self.closed { self.points[index.rem_euclid(n as isize) as usize] } else { self.points[index.clamp(0, n as isize - 1) as usize] }
    }

    fn span_points(&self, span: usize) -> (Vec3, Vec3, Vec3, Vec3) {
        let i = span as isize;
        (self.vertex(i - 1), self.vertex(i), self.vertex(i + 1), self.vertex(i + 2))
    }

    fn span_point(&self, span: usize, u: f32) -> Vec3 {
        let (p0, p1, p2, p3) = self.span_points(span);
        match self.kind {
            SplineKind::Catmull => catmull_rom(p0, p1, p2, p3, u),
            SplineKind::Bezier => {
                let b1 = p1 + (p2 - p0) / 6.0;
                let b2 = p2 - (p3 - p1) / 6.0;
                cubic_bezier(p1, b1, b2, p2, u)
            }
        }
    }

    fn span_derivative(&self, span: usize, u: f32) -> Vec3 {
        let (p0, p1, p2, p3) = self.span_points(span);
        match self.kind {
            SplineKind::Catmull => catmull_rom_derivative(p0, p1, p2, p3, u),
            SplineKind::Bezier => {
                let b1 = p1 + (p2 - p0) / 6.0;
                let b2 = p2 - (p3 - p1) / 6.0;
                cubic_bezier_derivative(p1, b1, b2, p2, u)
            }
        }
    }

    /// Span index and local parameter of a normalized parameter.
    fn locate(&self, t: f32) -> (usize, f32) {
        let spans = self.spans();
        let t = if t.is_finite() { t } else { 0.0 };
        let t = if self.closed { t.rem_euclid(1.0) } else { t.clamp(0.0, 1.0) };
        let scaled = t * spans as f32;
        let span = (scaled.floor() as usize).min(spans - 1);
        (span, (scaled - span as f32).clamp(0.0, 1.0))
    }
}

fn catmull_rom(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, t: f32) -> Vec3 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * (2.0 * p1 + (-p0 + p2) * t + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2 + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

fn catmull_rom_derivative(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, t: f32) -> Vec3 {
    0.5 * ((-p0 + p2) + 2.0 * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t + 3.0 * (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t)
}

fn cubic_bezier(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, t: f32) -> Vec3 {
    let s = 1.0 - t;
    p0 * (s * s * s) + p1 * (3.0 * s * s * t) + p2 * (3.0 * s * t * t) + p3 * (t * t * t)
}

fn cubic_bezier_derivative(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, t: f32) -> Vec3 {
    let s = 1.0 - t;
    3.0 * ((p1 - p0) * (s * s) + (p2 - p1) * (2.0 * s * t) + (p3 - p2) * (t * t))
}

/// A running `path.follow`: moves one object along a spline at constant speed.
#[derive(Clone, Debug, PartialEq)]
pub struct PathFollow {
    /// The object moved by the follower.
    pub object: ObjectId,
    /// The curve it follows (a copy: editing the script's spline does not move a running follower).
    pub spline: Spline,
    /// Speed in metres per second.
    pub speed: f32,
    /// Starts again at the beginning after the end.
    pub looped: bool,
    /// Turns the object's local -Z along the tangent.
    pub orient: bool,
    /// Distance travelled so far, in metres.
    pub distance: f32,
    /// An open path reached its end (the follower holds its last pose).
    pub finished: bool,
}

/// Every `path.follow` of a world, oldest first.
#[derive(Clone, Debug, Default)]
pub struct PathFollowers {
    list: Vec<(u64, PathFollow)>,
    next: u64,
}

impl PathFollowers {
    /// Starts a follower and returns its id.
    pub fn add(&mut self, follow: PathFollow) -> u64 {
        self.next += 1;
        self.list.push((self.next, follow));
        self.next
    }

    pub fn get(&self, id: u64) -> Option<&PathFollow> {
        self.list.iter().find(|(i, _)| *i == id).map(|(_, f)| f)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut PathFollow> {
        self.list.iter_mut().find(|(i, _)| *i == id).map(|(_, f)| f)
    }

    /// Stops and removes a follower; `false` when it was already gone.
    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.list.len();
        self.list.retain(|(i, _)| *i != id);
        self.list.len() != before
    }

    /// Followers are runtime handles, not snapshot state. Keep the order and progress of
    /// survivors, including completed paths, but never let a reused slot inherit a follower.
    pub(crate) fn retain_live(&mut self, scene: &Scene) {
        self.list.retain(|(_, f)| scene.contains(f.object));
    }

    pub fn clear(&mut self) {
        self.list.clear();
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &PathFollow> {
        self.list.iter().map(|(_, f)| f)
    }
}

/// The fixed-step body: moves every follower along its spline. Runs after cloth, before interpolation closes the step.
pub(crate) fn update_followers(world: &mut World, dt: f32) {
    if world.path_followers.is_empty() || !dt.is_finite() || dt <= 0.0 {
        return;
    }
    let scene = &mut world.scene;
    world.path_followers.list.retain_mut(|(_, follow)| {
        // A raw scene edit can bypass World retirement. Check the owner before skipping
        // a completed path: its handle and copy of the spline must not live forever.
        let Some(object) = scene.get(follow.object) else { return false };
        if follow.finished {
            return true;
        }
        let total = follow.spline.length();
        if !total.is_finite() || total <= MIN_LENGTH {
            follow.finished = true;
            return true;
        }
        let speed = if follow.speed.is_finite() { follow.speed.max(0.0) } else { 0.0 };
        follow.distance += speed * dt;
        if follow.distance >= total {
            if follow.looped {
                follow.distance = follow.distance.rem_euclid(total);
            } else {
                follow.distance = total;
                follow.finished = true;
            }
        }
        let (position, tangent) = follow.spline.at_distance_with_tangent(follow.distance);
        if !position.is_finite() {
            follow.finished = true;
            return true;
        }
        let parent = object.parent();
        let rotation = if follow.orient && tangent.length_squared() > MIN_TANGENT * MIN_TANGENT {
            Quat::from_rotation_arc(Vec3::NEG_Z, tangent.normalize())
        } else {
            object.transform.rotation
        };
        let (local_position, local_rotation) = match parent {
            Some(parent) => {
                let world_from_parent = scene.world_matrix(parent);
                let (_, parent_rotation, _) = world_from_parent.to_scale_rotation_translation();
                (world_from_parent.inverse().transform_point3(position), parent_rotation.inverse() * rotation)
            }
            None => (position, rotation),
        };
        if let Some(object) = scene.get_mut(follow.object) {
            object.transform.position = if local_position.is_finite() { local_position } else { position };
            object.transform.rotation = local_rotation;
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(points: &[Vec3]) -> Spline {
        Spline::new(points.to_vec(), false, SplineKind::Catmull)
    }

    #[test]
    fn rewind_drops_finished_and_running_future_paths_without_moving_the_restored_slot() {
        let mut world = World::new();
        let survivor = world.spawn_empty();
        let original = world.spawn_empty();
        world.scene[original].transform.position = Vec3::Y;
        let checkpoint = world.snapshot();
        assert!(world.destroy_object(original));
        let future = world.spawn_empty();
        assert_eq!(future.index(), original.index());
        assert_ne!(future, original);

        let path = |object, speed| PathFollow {
            object,
            spline: open(&[Vec3::ZERO, Vec3::X]),
            speed,
            looped: false,
            orient: false,
            distance: 0.0,
            finished: false,
        };
        let finished = world.path_followers.add(path(future, 2.0));
        let live = world.path_followers.add(path(survivor, 0.25));
        let running = world.path_followers.add(path(future, 0.25));
        update_followers(&mut world, 1.0);
        assert!(world.path_followers.get(finished).unwrap().finished);
        assert!(!world.path_followers.get(running).unwrap().finished);

        world.restore(&checkpoint).unwrap();
        // Even a paused game can inspect these handles before the next fixed step.
        assert!(world.path_followers.get(finished).is_none());
        assert!(world.path_followers.get(running).is_none());
        assert_eq!(world.path_followers.get(live).unwrap().distance, 0.25);
        update_followers(&mut world, 4.0);
        assert_eq!(world.scene[original].transform.position, Vec3::Y);
        assert!(world.path_followers.get(live).unwrap().finished);
        world.scene.clear_objects();
        update_followers(&mut world, 0.016);
        assert!(world.path_followers.is_empty());
    }

    #[test]
    fn a_two_point_spline_is_the_straight_line_between_them() {
        let line = open(&[Vec3::new(0.0, 2.0, 0.0), Vec3::new(4.0, 2.0, 0.0)]);
        assert!((line.length() - 4.0).abs() < 1e-3, "length {}", line.length());
        assert!(line.point(0.0).distance(Vec3::new(0.0, 2.0, 0.0)) < 1e-5);
        assert!(line.point(1.0).distance(Vec3::new(4.0, 2.0, 0.0)) < 1e-5);
        assert!(line.point(0.5).distance(Vec3::new(2.0, 2.0, 0.0)) < 1e-4);
        assert!(line.at_distance(2.0).distance(Vec3::new(2.0, 2.0, 0.0)) < 1e-3);
        assert!(line.tangent(0.5).normalize().distance(Vec3::X) < 1e-4);
    }

    #[test]
    fn equal_distance_steps_are_the_same_length_along_the_curve() {
        let curve = Spline::new(
            vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 0.0), Vec3::new(2.0, 2.0, 0.0), Vec3::new(4.0, 2.0, 0.0)],
            false,
            SplineKind::Catmull,
        );
        let total = curve.length();
        let step = total / 32.0;
        let mut previous = curve.at_distance(0.0);
        for i in 1..=32 {
            let point = curve.at_distance(step * i as f32);
            let walked = point.distance(previous);
            assert!((walked - step).abs() < step * 0.05, "step {i}: {walked} != {step}");
            previous = point;
        }
    }

    #[test]
    fn closest_finds_the_nearest_point_on_the_curve() {
        let curve = open(&[Vec3::new(0.0, 0.0, 0.0), Vec3::new(10.0, 0.0, 0.0)]);
        let near = curve.closest(Vec3::new(3.0, 2.0, 0.0));
        assert!(near.point.distance(Vec3::new(3.0, 0.0, 0.0)) < 1e-3, "{:?}", near.point);
        assert!((near.distance - 2.0).abs() < 1e-3);
        // `t` is the normalized curve parameter (it only equals distance / total on a straight line); it must name the
        // point that was found.
        assert!(curve.point(near.t).distance(near.point) < 1e-4, "t {} names {:?}", near.t, curve.point(near.t));
        let beyond = curve.closest(Vec3::new(20.0, 0.0, 0.0));
        assert!(beyond.point.distance(Vec3::new(10.0, 0.0, 0.0)) < 1e-3);
    }

    #[test]
    fn a_closed_spline_wraps_and_returns_to_its_start() {
        let looped = Spline::new(
            vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 2.0), Vec3::new(0.0, 0.0, 2.0)],
            true,
            SplineKind::Catmull,
        );
        let total = looped.length();
        assert!(total > 7.0, "a 2x2 loop is about 8 m, got {total}");
        assert!(looped.point(0.0).distance(looped.point(1.0)) < 1e-4);
        assert!(looped.at_distance(0.0).distance(looped.at_distance(total)) < 1e-3);
        let wrapped = looped.at_distance(total + total * 0.25);
        let quarter = looped.at_distance(total * 0.25);
        assert!(wrapped.distance(quarter) < 1e-3);
    }

    #[test]
    fn extrude_builds_a_strip_for_two_points_and_a_tube_for_a_circle() {
        let road = open(&[Vec3::new(0.0, 0.0, 0.0), Vec3::new(10.0, 0.0, 0.0)]);
        let strip = road.extrude(&[Vec2::new(-1.0, 0.0), Vec2::new(1.0, 0.0)]);
        assert_eq!(strip.vertices.len(), (EXTRUDE_SAMPLES_PER_SPAN + 1) * 2);
        assert_eq!(strip.indices.len(), EXTRUDE_SAMPLES_PER_SPAN * 6);
        let bounds = strip.bounds();
        assert!((bounds.size().x - 10.0).abs() < 1e-3, "road runs 10 m: {:?}", bounds.size());
        assert!((bounds.size().z - 2.0).abs() < 1e-3, "road is 2 m wide: {:?}", bounds.size());

        let pipe = road.extrude(&[Vec2::new(0.0, -0.5), Vec2::new(0.5, 0.0), Vec2::new(0.0, 0.5), Vec2::new(-0.5, 0.0)]);
        assert_eq!(pipe.vertices.len(), (EXTRUDE_SAMPLES_PER_SPAN + 1) * 4);
        assert_eq!(pipe.indices.len(), EXTRUDE_SAMPLES_PER_SPAN * 4 * 6);
        assert!(pipe.bounds().size().y > 0.9 && pipe.bounds().size().z > 0.9);
    }

    #[test]
    fn a_spline_is_a_component_and_is_saved_with_its_object() {
        let mut world = World::new();
        let id = world.spawn_empty();
        world.scene[id].name = "rail".into();
        let points = vec![Vec3::ZERO, Vec3::new(2.0, 1.0, 0.0), Vec3::new(4.0, 0.0, 2.0)];
        world.scene[id].spline = Some(Spline::new(points.clone(), true, SplineKind::Bezier));
        let doc = crate::doc::capture(&mut world);
        assert_eq!(doc.nodes.len(), 1);
        assert!(doc.nodes[0].component("spline").is_some(), "the curve is written to the scene");
        let mut back = World::new();
        crate::doc::instantiate(&doc, &mut back).unwrap();
        let loaded = back.find_node(&doc.nodes[0].id).unwrap();
        let spline = back.scene[loaded].spline.as_ref().expect("the spline survived the round trip");
        assert_eq!(spline.points, points);
        assert!(spline.closed);
        assert_eq!(spline.kind, SplineKind::Bezier);
    }
}

//! Setting objects down on what is under them. The underside is measured on the real geometry (meshes of the whole
//! branch, or the collider of an object without one), so the pivot, the rotation and the scale do not matter.

use std::collections::HashSet;

use engine::physics::ColliderDebug;
use engine::{Command, Mat4, NodeId, ObjectId, Quat, Vec3};
use spark_reflect::Value;

use super::{SceneDocument, euler_degrees};
use crate::i18n::{t, tf};

/// Cells along each side of the underside: every cell sends one ray for its lowest point.
const CELLS: usize = 8;
const REACH: f32 = 10_000.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settle {
    /// Straight down in the world, one object after another.
    Floor,
    /// Along the object's own down axis: a lamp onto a wall, a sign onto a ramp.
    Surface,
    /// Straight down, and turned so that the object's up axis follows the surface.
    Normal,
    /// Straight down, the whole selection as one rigid piece.
    Group,
}

/// The lowest points of a branch, looking along `down`.
struct Underside {
    points: Vec<Vec3>,
    /// Extent along `down`.
    top: f32,
    bottom: f32,
}

impl SceneDocument {
    fn members(&self, ids: &[NodeId]) -> HashSet<ObjectId> {
        let mut out = HashSet::new();
        let mut todo: Vec<ObjectId> = ids.iter().filter_map(|id| self.object(id)).collect();
        while let Some(oid) = todo.pop() {
            if out.insert(oid) {
                todo.extend(self.world.scene[oid].child_ids().iter().copied());
            }
        }
        out
    }

    /// World triangles of the branch as a flat list of corners.
    fn corners(&self, members: &HashSet<ObjectId>) -> Vec<Vec3> {
        let mut out = Vec::new();
        for &oid in members {
            let node = &self.world.scene[oid];
            let Some(mesh) = node.mesh.and_then(|m| self.world.assets.mesh(m)) else { continue };
            let matrix = self.world.scene.world_matrix(oid);
            for triangle in mesh.indices.as_chunks::<3>().0 {
                let corner = |i: u32| mesh.vertices.get(i as usize).map(|v| matrix.transform_point3(Vec3::from(v.position)));
                if let [Some(a), Some(b), Some(c)] = triangle.map(corner) {
                    out.extend([a, b, c]);
                }
            }
        }
        if out.is_empty() {
            // No mesh: the outline of the colliders. Degenerate triangles still give their corner points.
            let mut debug = ColliderDebug::default();
            for &oid in members {
                debug.lines(&self.world, oid, |[a, b]| out.extend([a, b, b]));
            }
        }
        if out.is_empty() {
            out.extend(members.iter().flat_map(|oid| [self.world.scene.world_position(*oid); 3]));
        }
        out.retain(|p| p.is_finite());
        out.truncate(out.len() / 3 * 3);
        out
    }

    fn underside(corners: &[Vec3], down: Vec3) -> Option<Underside> {
        let (u, v) = down.any_orthonormal_pair();
        let flat = |p: Vec3| (p.dot(u), p.dot(v), p.dot(down));
        let mut low = [f32::INFINITY; 3];
        let mut high = [f32::NEG_INFINITY; 3];
        for (x, y, z) in corners.iter().map(|p| flat(*p)) {
            for (n, value) in [x, y, z].into_iter().enumerate() {
                low[n] = low[n].min(value);
                high[n] = high[n].max(value);
            }
        }
        if !low.iter().chain(&high).all(|x| x.is_finite()) {
            return None;
        }
        let size = [(high[0] - low[0]).max(1e-4), (high[1] - low[1]).max(1e-4)];
        let cell = |x: f32, y: f32| {
            let n = |value: f32, axis: usize| (((value - low[axis]) / size[axis] * CELLS as f32) as usize).min(CELLS - 1);
            n(y, 1) * CELLS + n(x, 0)
        };
        // The lowest corner of every cell, and the lowest point of the faces over the middle of every cell: a wide flat
        // box has corners only at its rim, but it can land on a post under its middle.
        let mut rim: Vec<Option<(f32, f32, f32)>> = vec![None; CELLS * CELLS];
        let mut middle: Vec<Option<f32>> = vec![None; CELLS * CELLS];
        for triangle in corners.as_chunks::<3>().0 {
            let [a, b, c] = triangle.map(flat);
            for p in [a, b, c] {
                let slot = &mut rim[cell(p.0, p.1)];
                if slot.is_none_or(|old| p.2 > old.2) {
                    *slot = Some(p);
                }
            }
            let area = (b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1);
            if area.abs() < 1e-9 {
                continue;
            }
            for (n, slot) in middle.iter_mut().enumerate() {
                let x = low[0] + ((n % CELLS) as f32 + 0.5) / CELLS as f32 * size[0];
                let y = low[1] + ((n / CELLS) as f32 + 0.5) / CELLS as f32 * size[1];
                let s = ((x - a.0) * (c.1 - a.1) - (c.0 - a.0) * (y - a.1)) / area;
                let r = ((b.0 - a.0) * (y - a.1) - (x - a.0) * (b.1 - a.1)) / area;
                if s >= 0. && r >= 0. && s + r <= 1. {
                    let z = a.2 + s * (b.2 - a.2) + r * (c.2 - a.2);
                    if slot.is_none_or(|old| z > old) {
                        *slot = Some(z);
                    }
                }
            }
        }
        // Rays along a shared edge of two floor tiles may slip between them: pull the rim in by a hair.
        let inset = |value: f32, axis: usize| {
            let center = (low[axis] + high[axis]) * 0.5;
            center + (value - center) * 0.999
        };
        let place = |x: f32, y: f32, z: f32| u * x + v * y + down * z;
        let mut points: Vec<Vec3> = rim.into_iter().flatten().map(|(x, y, z)| place(inset(x, 0), inset(y, 1), z)).collect();
        points.extend(middle.into_iter().enumerate().filter_map(|(n, z)| {
            let x = low[0] + ((n % CELLS) as f32 + 0.5) / CELLS as f32 * size[0];
            let y = low[1] + ((n / CELLS) as f32 + 0.5) / CELLS as f32 * size[1];
            Some(place(x, y, z?))
        }));
        Some(Underside { points, top: low[2], bottom: high[2] })
    }

    /// Boxes around colliders that have no visible mesh: invisible floors and walls still hold things up.
    fn bare_colliders(&self, skip: &HashSet<ObjectId>) -> Vec<(Vec3, Vec3)> {
        let mut debug = ColliderDebug::default();
        let mut out = Vec::new();
        for (oid, node) in self.world.scene.iter() {
            let solid = node.body.as_ref().is_some_and(|b| !b.sensor);
            if !solid || node.mesh.is_some() || node.terrain().is_some() || node.terrain_spec.is_some() || skip.contains(&oid) {
                continue;
            }
            if self.id_of(oid).is_some_and(|id| self.masked(&id)) {
                continue;
            }
            let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
            debug.lines(&self.world, oid, |line| {
                for p in line {
                    low = low.min(p);
                    high = high.max(p);
                }
            });
            if low.is_finite() && high.is_finite() {
                out.push((low, high));
            }
        }
        out
    }

    /// The first thing a ray meets, passing through `skip` and through what the view hides. Terrain answers with the
    /// detail drawn for a camera at `eye`.
    pub(crate) fn cast(
        &self,
        eye: Vec3,
        origin: Vec3,
        dir: Vec3,
        far: f32,
        skip: impl Fn(&Self, ObjectId) -> bool,
    ) -> Option<engine::PickHit> {
        let dir = dir.normalize_or_zero();
        let mut start = origin;
        let mut gone = 0.;
        // Every pass leaves one surface behind; a stack deeper than this is not worth waiting for.
        for _ in 0..64 {
            let mut hit = self.world.pick_from_view(eye, start, dir, far - gone, None)?;
            if !skip(self, hit.object) {
                hit.distance += gone;
                return Some(hit);
            }
            let step = hit.distance + (hit.distance.abs() * 1e-4).max(1e-4);
            start += dir * step;
            gone += step;
            if gone >= far {
                return None;
            }
        }
        None
    }

    /// How far the piece can go along `down` before it touches something (negative = it already sinks in), with the
    /// normal of what it touches first.
    fn clearance(&self, side: &Underside, down: Vec3, members: &HashSet<ObjectId>, waiting: &HashSet<ObjectId>) -> Option<(f32, Vec3)> {
        let boxes = self.bare_colliders(members);
        let middle = (side.top + side.bottom) * 0.5;
        let skip = |doc: &Self, oid: ObjectId| {
            members.contains(&oid) || waiting.contains(&oid) || doc.id_of(oid).is_some_and(|id| doc.masked(&id))
        };
        let mut best: Option<(f32, Vec3)> = None;
        for &point in &side.points {
            let depth = point.dot(down);
            // From the middle of the piece: a floor it stands in is found, a ceiling over it is not.
            let start = depth.min(middle) - 1e-3;
            let origin = point + down * (start - depth);
            let mut hit = self.cast(origin, origin, down, REACH, skip).map(|h| (h.distance, h.normal));
            for (low, high) in &boxes {
                if let Some(t) = enter_box(origin, down, *low, *high)
                    && hit.is_none_or(|(d, _)| t < d)
                {
                    hit = Some((t, -down));
                }
            }
            if let Some((distance, normal)) = hit {
                let gap = distance + start - depth;
                if best.is_none_or(|(old, _)| gap < old) {
                    best = Some((gap, normal));
                }
            }
        }
        best
    }

    fn shift(&self, id: &NodeId, by: Vec3, turn: Option<(Quat, Vec3)>) -> Result<Vec<Command>, String> {
        let oid = self.object(id).ok_or_else(|| t("hierarchy.selection_changed").to_owned())?;
        let scene = &self.world.scene;
        let parent = scene[oid].parent();
        let matrix = parent.map_or(Mat4::IDENTITY, |p| scene.world_matrix(p));
        let inverse = self.checked_parent_inverse(id, matrix)?;
        let mut position = scene.world_position(oid);
        let set = |path: &str, value: Value| Command::SetProperty { node: id.clone(), path: path.into(), value };
        let mut out = Vec::new();
        if let Some((turn, pivot)) = turn {
            position = pivot + turn * (position - pivot);
            let (_, rotation, _) = scene.world_parts(oid);
            let above = parent.map_or(Quat::IDENTITY, |p| scene.world_parts(p).1);
            out.push(set("transform.rotation", euler_degrees((above.inverse() * turn * rotation).normalize())));
        }
        out.push(set("transform.position", Value::Vec3(inverse.transform_point3(position + by).to_array())));
        Ok(out)
    }

    /// Commands for one rigid piece, or `None` when nothing is under it or it already stands.
    fn settle_piece(&self, ids: &[NodeId], mode: Settle, waiting: &HashSet<ObjectId>) -> Result<Option<Vec<Command>>, String> {
        let members = self.members(ids);
        let down = match (mode, ids) {
            (Settle::Surface, [id]) => {
                let oid = self.object(id).ok_or_else(|| t("hierarchy.selection_changed").to_owned())?;
                (self.world.scene.world_parts(oid).1 * Vec3::NEG_Y).normalize_or(Vec3::NEG_Y)
            }
            _ => Vec3::NEG_Y,
        };
        let mut corners = self.corners(&members);
        let Some(mut side) = Self::underside(&corners, down) else { return Ok(None) };
        let mut turn = None;
        if mode == Settle::Normal
            && let [id] = ids
            && let Some(oid) = self.object(id)
        {
            // The surface under the middle decides the tilt; the rim then decides the height.
            let pivot = self.world.scene.world_position(oid);
            let low = corners.iter().copied().fold(Vec3::INFINITY, Vec3::min);
            let high = corners.iter().copied().fold(Vec3::NEG_INFINITY, Vec3::max);
            let skip = |doc: &Self, oid: ObjectId| {
                members.contains(&oid) || waiting.contains(&oid) || doc.id_of(oid).is_some_and(|id| doc.masked(&id))
            };
            let middle = (low + high) * 0.5;
            let Some(hit) = self.cast(middle, middle, down, REACH, skip) else { return Ok(None) };
            let up = self.world.scene.world_parts(oid).1 * Vec3::Y;
            let rotation = Quat::from_rotation_arc(up.normalize_or(Vec3::Y), hit.normal);
            for p in &mut corners {
                *p = pivot + rotation * (*p - pivot);
            }
            let Some(turned) = Self::underside(&corners, down) else { return Ok(None) };
            side = turned;
            turn = Some((rotation, pivot)).filter(|(q, _)| q.angle_between(Quat::IDENTITY) > 1e-4);
        }
        let Some((gap, _)) = self.clearance(&side, down, &members, waiting) else { return Ok(None) };
        if gap.abs() < 1e-4 && turn.is_none() {
            return Ok(None);
        }
        let mut out = Vec::new();
        for id in ids {
            out.extend(self.shift(id, down * gap, turn)?);
        }
        Ok(Some(out))
    }

    /// Sets the selection down as one undo step. Returns how many pieces moved; the ones over nothing stay.
    pub fn settle_selected(&mut self, mode: Settle) -> Result<usize, String> {
        let tops = self.selected_roots();
        if tops.is_empty() {
            return Err(t("sceneview.nothing_selected").into());
        }
        let free: Vec<NodeId> = self.unlocked(&tops)?.into_iter().cloned().collect();
        if mode == Settle::Group || free.len() == 1 {
            let Some(commands) = self.settle_piece(&free, mode, &HashSet::new())? else { return Ok(0) };
            self.apply(Command::Batch(commands))?;
            self.note("history.dropped");
            return Ok(1);
        }
        // Lowest first: what lands later may stand on what landed before, never on where it used to be.
        let mut order: Vec<(f32, NodeId)> =
            free.iter().filter_map(|id| Some((self.branch_bounds(self.object(id)?).min.y, id.clone()))).collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.as_one("history.dropped", |doc| {
            let mut moved = 0;
            for n in 0..order.len() {
                let rest: Vec<NodeId> = order[n + 1..].iter().map(|(_, id)| id.clone()).collect();
                let waiting = doc.members(&rest);
                if let Some(commands) = doc.settle_piece(std::slice::from_ref(&order[n].1), mode, &waiting)? {
                    doc.apply(Command::Batch(commands))?;
                    moved += 1;
                }
            }
            Ok(moved)
        })
    }

    /// The offset that puts the underside of a branch at `point`, for something dropped onto a surface.
    pub(crate) fn rest_on(&mut self, id: &NodeId, point: Vec3) -> Result<(), String> {
        let members = self.members(std::slice::from_ref(id));
        let low = self.corners(&members).into_iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        if !low.is_finite() {
            return Err(tf("view_tools.no_surface", &[]));
        }
        let commands = self.shift(id, Vec3::Y * (point.y - low), None)?;
        self.extend_last(Command::Batch(commands))
    }
}

/// Distance to the near side of an axis-aligned box (`None` = missed, or the ray starts inside or behind).
fn enter_box(origin: Vec3, dir: Vec3, low: Vec3, high: Vec3) -> Option<f32> {
    let (mut enter, mut leave) = (0_f32, f32::INFINITY);
    for n in 0..3 {
        if dir[n].abs() < 1e-6 {
            if !(low[n]..=high[n]).contains(&origin[n]) {
                return None;
            }
            continue;
        }
        let (a, b) = ((low[n] - origin[n]) / dir[n], (high[n] - origin[n]) / dir[n]);
        enter = enter.max(a.min(b));
        leave = leave.min(a.max(b));
    }
    (enter > 0. && enter <= leave).then_some(enter)
}

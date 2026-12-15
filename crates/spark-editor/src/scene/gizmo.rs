//! Gizmo math: which handle is under the mouse, and what a drag of it means as a translation, rotation or scale.
//!
//! No egui and no GPU here: a camera, the size of the view and mouse positions go in, new local transforms come out,
//! so the whole interaction is tested with plain numbers. The view (`view.rs`) draws the handles and turns the
//! results into commands.

use engine::{Camera, Mat4, Quat, Transform, Vec2, Vec3};

/// What the left mouse button does in the scene view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tool {
    /// Click to select; no gizmo.
    Select,
    Move,
    Rotate,
    Scale,
}

/// The axes a gizmo is aligned to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    /// The world axes.
    World,
    /// The node's own axes.
    Local,
}

/// A part of a gizmo that can be dragged. Axes are 0 = X, 1 = Y, 2 = Z.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    /// The arrow (move), ring (rotate) or box (scale) of one axis.
    Axis(usize),
    /// The square between two axes: moves in the plane whose normal is this axis.
    Plane(usize),
    /// The middle: moves in the plane of the screen, or scales all axes together.
    Center,
}

/// Height of a gizmo on screen, in pixels of the view (the same at every distance).
pub const GIZMO_PIXELS: f32 = 120.0;
/// How close (pixels) the mouse must be to a line of the gizmo to grab it.
pub const GRAB_PIXELS: f32 = 9.0;
/// The plane squares sit between these fractions of the axis length.
pub const PLANE_NEAR: f32 = 0.28;
pub const PLANE_FAR: f32 = 0.5;
/// Segments a rotation ring is drawn and hit-tested with.
pub const RING_SEGMENTS: usize = 64;

/// A gizmo placed in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gizmo {
    pub origin: Vec3,
    /// Unit vectors of the three axes in world space.
    pub axes: [Vec3; 3],
    /// Length of an axis in world units (chosen so that it is [`GIZMO_PIXELS`] long on screen).
    pub size: f32,
}

/// World units that cover `pixels` on screen at `point`.
pub fn world_per_pixels(camera: &Camera, screen_height: f32, point: Vec3, pixels: f32) -> f32 {
    let h = screen_height.max(1.0);
    match camera.ortho {
        Some(height) => height.max(0.001) * pixels / h,
        None => {
            let depth = (point - camera.position).dot(camera.forward()).max(camera.near.max(0.001));
            2.0 * depth * (camera.fov.clamp(1.0, 179.0).to_radians() * 0.5).tan() * pixels / h
        }
    }
}

impl Gizmo {
    /// A gizmo at `origin`, aligned to the world or to `rotation`, sized for the view.
    pub fn new(origin: Vec3, rotation: Quat, space: Space, camera: &Camera, screen_height: f32) -> Self {
        let axes = match space {
            Space::World => [Vec3::X, Vec3::Y, Vec3::Z],
            Space::Local => [rotation * Vec3::X, rotation * Vec3::Y, rotation * Vec3::Z],
        };
        Self { origin, axes, size: world_per_pixels(camera, screen_height, origin, GIZMO_PIXELS) }
    }

    /// The end of an axis.
    pub fn tip(&self, axis: usize) -> Vec3 {
        self.origin + self.axes[axis] * self.size
    }

    /// The two axes that span the plane with normal `axis`.
    pub fn plane_axes(&self, axis: usize) -> (Vec3, Vec3) {
        (self.axes[(axis + 1) % 3], self.axes[(axis + 2) % 3])
    }

    /// The corners of the plane square of `axis`.
    pub fn plane_corners(&self, axis: usize) -> [Vec3; 4] {
        let (u, v) = self.plane_axes(axis);
        let (a, b) = (PLANE_NEAR * self.size, PLANE_FAR * self.size);
        [self.origin + u * a + v * a, self.origin + u * b + v * a, self.origin + u * b + v * b, self.origin + u * a + v * b]
    }

    /// Points of the rotation ring of `axis` (closed: the last point equals the first).
    pub fn ring(&self, axis: usize) -> Vec<Vec3> {
        let (u, v) = self.plane_axes(axis);
        (0..=RING_SEGMENTS)
            .map(|i| {
                let a = i as f32 / RING_SEGMENTS as f32 * std::f32::consts::TAU;
                self.origin + (u * a.cos() + v * a.sin()) * self.size
            })
            .collect()
    }

    /// The handle of `tool` under the mouse, if any.
    pub fn hit(&self, tool: Tool, camera: &Camera, screen: Vec2, mouse: Vec2) -> Option<Handle> {
        let project = |p: Vec3| camera.world_to_screen(p, screen).map(|(px, _)| px);
        let center = project(self.origin)?;
        match tool {
            Tool::Select => None,
            Tool::Move | Tool::Scale => {
                if center.distance(mouse) <= GRAB_PIXELS * 1.2 {
                    return Some(Handle::Center);
                }
                if tool == Tool::Move {
                    for axis in 0..3 {
                        let corners = self.plane_corners(axis).map(project);
                        if let [Some(a), Some(b), Some(c), Some(d)] = corners
                            && in_quad(mouse, [a, b, c, d])
                        {
                            return Some(Handle::Plane(axis));
                        }
                    }
                }
                let mut best: Option<(f32, usize)> = None;
                for axis in 0..3 {
                    let Some(tip) = project(self.tip(axis)) else { continue };
                    let d = distance_to_segment(mouse, center, tip);
                    if d <= GRAB_PIXELS && best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, axis));
                    }
                }
                best.map(|(_, axis)| Handle::Axis(axis))
            }
            Tool::Rotate => {
                let mut best: Option<(f32, usize)> = None;
                for axis in 0..3 {
                    let points: Vec<Option<Vec2>> = self.ring(axis).into_iter().map(project).collect();
                    for pair in points.windows(2) {
                        let (Some(a), Some(b)) = (pair[0], pair[1]) else { continue };
                        let d = distance_to_segment(mouse, a, b);
                        if d <= GRAB_PIXELS && best.is_none_or(|(bd, _)| d < bd) {
                            best = Some((d, axis));
                        }
                    }
                }
                best.map(|(_, axis)| Handle::Axis(axis))
            }
        }
    }
}

/// Distance from `p` to the segment `a`-`b` (2D).
pub fn distance_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_squared();
    if len2 < 1e-12 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// Whether `p` is inside the convex quad (corners in order, either winding).
fn in_quad(p: Vec2, q: [Vec2; 4]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let (a, b) = (q[i], q[(i + 1) % 4]);
        let cross = (b - a).perp_dot(p - a);
        if cross.abs() < 1e-9 {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    sign != 0.0
}

/// Parameter `t` of the point of the line `origin + t * axis` that is closest to a ray. `None` when the ray runs
/// (nearly) parallel to the line. `axis` and `dir` are unit vectors.
pub fn axis_param(origin: Vec3, axis: Vec3, ray_origin: Vec3, dir: Vec3) -> Option<f32> {
    let w = origin - ray_origin;
    let b = axis.dot(dir);
    let denom = 1.0 - b * b;
    if denom < 1e-4 {
        return None;
    }
    let t = (b * dir.dot(w) - axis.dot(w)) / denom;
    t.is_finite().then_some(t)
}

/// Where a ray meets the plane through `origin` with `normal`. `None` when it runs along the plane or the plane is
/// behind the ray.
pub fn plane_hit(origin: Vec3, normal: Vec3, ray_origin: Vec3, dir: Vec3) -> Option<Vec3> {
    let denom = dir.dot(normal);
    if denom.abs() < 1e-4 {
        return None;
    }
    let s = (origin - ray_origin).dot(normal) / denom;
    (s.is_finite() && s >= 0.0).then(|| ray_origin + dir * s)
}

/// Rounds to a multiple of `step` (no rounding without a positive step).
pub fn snap(value: f32, step: Option<f32>) -> f32 {
    match step {
        Some(s) if s > 0.0 => (value / s).round() * s,
        _ => value,
    }
}

/// What a drag has done so far, in world terms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Delta {
    /// Move by this world vector.
    Translate(Vec3),
    /// Turn by `angle` radians around the world axis `axis` through the pivot.
    Rotate { axis: Vec3, angle: f32 },
    /// Multiply the scale by these factors along the node's own X, Y and Z.
    Scale(Vec3),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Start {
    /// Distance along the axis at the start.
    Axis(f32),
    /// The point of the plane under the mouse at the start.
    Plane(Vec3),
    /// The angle on the ring at the start.
    Angle(f32),
    /// The mouse position at the start (uniform scale).
    Mouse(Vec2),
}

/// A drag of one handle in progress.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drag {
    pub tool: Tool,
    pub handle: Handle,
    /// The gizmo as it was when the drag began (it does not follow the node while dragging).
    pub gizmo: Gizmo,
    start: Start,
}

impl Drag {
    /// Starts dragging `handle`. `None` when the mouse ray cannot be related to the handle (looking along the axis).
    pub fn begin(tool: Tool, handle: Handle, gizmo: Gizmo, camera: &Camera, screen: Vec2, mouse: Vec2) -> Option<Self> {
        let (ro, rd) = camera.screen_to_ray(mouse, screen);
        let start = match (tool, handle) {
            (Tool::Select, _) => return None,
            (Tool::Rotate, Handle::Axis(a)) => Start::Angle(ring_angle(&gizmo, a, ro, rd)?),
            (Tool::Rotate, _) => return None,
            (Tool::Scale, Handle::Center) => Start::Mouse(mouse),
            (Tool::Scale, Handle::Plane(_)) => return None,
            (_, Handle::Axis(a)) => Start::Axis(axis_param(gizmo.origin, gizmo.axes[a], ro, rd)?),
            (Tool::Move, Handle::Plane(a)) => Start::Plane(plane_hit(gizmo.origin, gizmo.axes[a], ro, rd)?),
            (Tool::Move, Handle::Center) => Start::Plane(plane_hit(gizmo.origin, camera.forward(), ro, rd)?),
        };
        Some(Self { tool, handle, gizmo, start })
    }

    /// The change for the current mouse position. `step` snaps it: meters for a move, radians for a rotation, a
    /// factor step (0.1 = 10 %) for a scale. `None` when the position gives no answer (the result would jump): the
    /// caller keeps the last one.
    pub fn update(&self, camera: &Camera, screen: Vec2, mouse: Vec2, step: Option<f32>) -> Option<Delta> {
        let g = &self.gizmo;
        let (ro, rd) = camera.screen_to_ray(mouse, screen);
        match (self.tool, self.handle, self.start) {
            (Tool::Move, Handle::Axis(a), Start::Axis(t0)) => {
                let t = axis_param(g.origin, g.axes[a], ro, rd)?;
                Some(Delta::Translate(g.axes[a] * snap(t - t0, step)))
            }
            (Tool::Move, Handle::Plane(a), Start::Plane(p0)) => {
                let p = plane_hit(g.origin, g.axes[a], ro, rd)?;
                let (u, v) = g.plane_axes(a);
                let d = p - p0;
                Some(Delta::Translate(u * snap(d.dot(u), step) + v * snap(d.dot(v), step)))
            }
            (Tool::Move, Handle::Center, Start::Plane(p0)) => {
                let p = plane_hit(g.origin, camera.forward(), ro, rd)?;
                let d = p - p0;
                // Snapping in the view plane uses the world axes, so the result stays on the grid.
                Some(Delta::Translate(match step {
                    Some(_) => Vec3::new(snap(d.x, step), snap(d.y, step), snap(d.z, step)),
                    None => d,
                }))
            }
            (Tool::Rotate, Handle::Axis(a), Start::Angle(a0)) => {
                let angle = ring_angle(g, a, ro, rd)?;
                // The short way round: a drag across the -pi / +pi seam must not spin the node a whole turn.
                let mut d = angle - a0;
                if d > std::f32::consts::PI {
                    d -= std::f32::consts::TAU;
                } else if d < -std::f32::consts::PI {
                    d += std::f32::consts::TAU;
                }
                Some(Delta::Rotate { axis: g.axes[a], angle: snap(d, step) })
            }
            (Tool::Scale, Handle::Axis(a), Start::Axis(t0)) => {
                if t0.abs() < g.size * 0.05 {
                    return None;
                }
                let t = axis_param(g.origin, g.axes[a], ro, rd)?;
                let mut f = Vec3::ONE;
                f[a] = snap_factor(t / t0, step);
                Some(Delta::Scale(f))
            }
            (Tool::Scale, Handle::Center, Start::Mouse(m0)) => {
                // Right and up grow, left and down shrink; 150 pixels double the size.
                let d = mouse - m0;
                Some(Delta::Scale(Vec3::splat(snap_factor(1.0 + (d.x - d.y) / 150.0, step))))
            }
            _ => None,
        }
    }
}

fn snap_factor(f: f32, step: Option<f32>) -> f32 {
    let lowest = step.filter(|s| *s > 0.0).unwrap_or(0.001);
    snap(f, step).clamp(lowest, 1000.0)
}

/// Angle of the mouse ray on the ring of `axis`, measured from the first plane axis towards the second.
fn ring_angle(g: &Gizmo, axis: usize, ro: Vec3, rd: Vec3) -> Option<f32> {
    // A ring seen edge-on has no usable intersection.
    if rd.dot(g.axes[axis]).abs() < 0.05 {
        return None;
    }
    let hit = plane_hit(g.origin, g.axes[axis], ro, rd)?;
    let (u, v) = g.plane_axes(axis);
    let d = hit - g.origin;
    if d.length_squared() < 1e-10 {
        return None;
    }
    Some(d.dot(v).atan2(d.dot(u)))
}

/// Where a node was when a drag began.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeStart {
    /// Its local transform.
    pub local: Transform,
    /// World matrix of its parent (identity for a root).
    pub parent: Mat4,
}

impl NodeStart {
    fn world_position(&self) -> Vec3 {
        self.parent.transform_point3(self.local.position)
    }
}

/// The local transform of a node after `delta`, for a drag that began at `start` with the gizmo at `pivot`.
/// Translations and rotations are given in world space and converted into the space of the node's parent (a parent
/// with a degenerate scale leaves the node where it is).
pub fn apply_delta(delta: Delta, pivot: Vec3, start: &NodeStart) -> Transform {
    let inverse = start.parent.inverse();
    if !inverse.is_finite() {
        return start.local;
    }
    let mut out = start.local;
    match delta {
        Delta::Translate(v) => out.position = inverse.transform_point3(start.world_position() + v),
        Delta::Rotate { axis, angle } => {
            let turn = Quat::from_axis_angle(axis.normalize_or(Vec3::Y), angle);
            let world = pivot + turn * (start.world_position() - pivot);
            out.position = inverse.transform_point3(world);
            let (_, parent_rotation, _) = start.parent.to_scale_rotation_translation();
            // world' = turn * (parent * local)  =>  local' = parent^-1 * turn * parent * local
            out.rotation = (parent_rotation.inverse() * turn * parent_rotation * start.local.rotation).normalize();
        }
        Delta::Scale(f) => out.scale = start.local.scale * f,
    }
    if out.position.is_finite() && out.rotation.is_finite() && out.scale.is_finite() { out } else { start.local }
}

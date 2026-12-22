//! What extensions draw in the scene view, and the handles the mouse can drag there.
//!
//! A frame goes like this: the extensions record marks in world space ([`super::Extensions::marks`]), then the view
//! asks [`Tools::mouse`] whether the mouse belongs to a handle, and draws the rest with [`Tools::paint`]. The place of
//! a dragged handle reaches the script as the result of `draw:handle` one frame later.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, vec2};
use engine::script::tool;
use engine::{Camera, Color, Vec2, Vec3};
use mlua::{Lua, MultiValue, Table, UserData, UserDataMethods, Value};

use super::{host, rt};
use crate::theme;

/// Lines one call may draw: more would only slow the view down.
const MAX_MARKS: usize = 100_000;
/// How near to a handle a press takes it, in points.
const GRAB: f32 = 12.;
const CIRCLE: usize = 40;

pub(super) fn ink(c: Color) -> Color32 {
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    Color32::from_rgba_unmultiplied(byte(c.r), byte(c.g), byte(c.b), byte(c.a))
}

pub(crate) enum Mark {
    Line(Vec3, Vec3, Stroke),
    Dot(Vec3, f32, Color32),
    Text(Vec3, String, f32, Color32),
    Handle { key: String, at: Vec3, color: Color32, way: Way },
}

/// Where a handle can go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Way {
    /// In the plane of the screen.
    Free,
    Axis(Vec3),
    /// In the plane with this normal.
    Plane(Vec3),
}

struct Held {
    key: String,
    way: Way,
    from: Vec3,
    /// From the handle to the point under the mouse at the press.
    grip: Vec3,
    at: Vec3,
    released: bool,
}

/// The marks of this frame and the handle under the mouse.
#[derive(Default)]
pub(crate) struct Tools {
    pub marks: Vec<Mark>,
    held: Option<Held>,
    hover: Option<String>,
}

fn meet(way: Way, from: Vec3, cam: &Camera, screen: Vec2, mouse: Vec2) -> Option<Vec3> {
    let (origin, dir) = cam.screen_to_ray(mouse, screen);
    let plane = |normal: Vec3| {
        let slope = dir.dot(normal);
        let t = (from - origin).dot(normal) / slope;
        // A plane seen on its edge or behind the camera has no usable point.
        (slope.abs() > 1e-4 && t > 0. && t < 1e6).then(|| origin + dir * t)
    };
    match way {
        Way::Free => plane(cam.forward()),
        Way::Plane(normal) => plane(normal),
        Way::Axis(axis) => {
            // The point of the axis nearest to the ray.
            let b = axis.dot(dir);
            let d = 1. - b * b;
            let w = from - origin;
            (d > 1e-4).then(|| from + axis * ((b * dir.dot(w) - axis.dot(w)) / d))
        }
    }
    .filter(|p| p.is_finite())
}

impl Tools {
    pub fn held(&self) -> bool {
        self.held.is_some()
    }

    /// The drag ended and the script has seen the last place; `true` once.
    pub fn finished(&mut self) -> bool {
        let done = self.held.as_ref().is_some_and(|h| h.released);
        if done {
            self.held = None;
        }
        done
    }

    /// Takes the mouse when it is on a handle. `true` = the view must not use it for anything else.
    pub fn mouse(&mut self, ui: &egui::Ui, response: &egui::Response, cam: &Camera, rect: Rect) -> bool {
        let screen = Vec2::new(rect.width(), rect.height());
        let local = |p: Pos2| Vec2::new(p.x - rect.min.x, p.y - rect.min.y);
        let (pressed, down, press, pointer) =
            ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.press_origin(), i.pointer.latest_pos()));
        if let Some(held) = &mut self.held {
            if let Some(p) = pointer.and_then(|p| meet(held.way, held.from, cam, screen, local(p))) {
                held.at = p - held.grip;
            }
            held.released |= !down;
            ui.ctx().request_repaint();
            return true;
        }
        let nearest = |at: Pos2| {
            let mouse = local(at);
            let handles = self.marks.iter().filter_map(|m| match m {
                Mark::Handle { key, at, way, .. } => {
                    let (p, depth) = cam.world_to_screen(*at, screen)?;
                    (p.distance(mouse) <= GRAB).then_some((key, *at, *way, depth))
                }
                _ => None,
            });
            handles.min_by(|a, b| a.3.total_cmp(&b.3)).map(|(key, at, way, _)| (key.clone(), at, way))
        };
        self.hover = pointer.filter(|p| response.hovered() && rect.contains(*p)).and_then(nearest).map(|h| h.0);
        if pressed
            && response.is_pointer_button_down_on()
            && let Some(p) = press
            && let Some((key, at, way)) = nearest(p)
        {
            let grip = meet(way, at, cam, screen, local(p)).map_or(Vec3::ZERO, |hit| hit - at);
            self.held = Some(Held { key, way, from: at, grip, at, released: false });
            return true;
        }
        false
    }

    pub fn paint(&self, painter: &egui::Painter, cam: &Camera, rect: Rect) {
        let screen = Vec2::new(rect.width(), rect.height());
        let project = |p: Vec3| cam.world_to_screen(p, screen).map(|(p, _)| Pos2::new(rect.min.x + p.x, rect.min.y + p.y));
        for mark in &self.marks {
            match mark {
                Mark::Line(a, b, stroke) => {
                    if let Some((a, b)) = crate::scene::view::clip_segment(cam, *a, *b)
                        && let (Some(a), Some(b)) = (project(a), project(b))
                    {
                        painter.line_segment([a, b], *stroke);
                    }
                }
                Mark::Dot(at, radius, color) => {
                    if let Some(p) = project(*at) {
                        painter.circle_filled(p, *radius, *color);
                    }
                }
                Mark::Text(at, text, size, color) => {
                    if let Some(p) = project(*at) {
                        let galley = painter.layout_no_wrap(text.clone(), FontId::proportional(*size), *color);
                        let area = Align2::CENTER_BOTTOM.anchor_size(p - vec2(0., 8.), galley.size());
                        painter.rect_filled(area.expand2(vec2(5., 2.)), 3., theme::PANEL.gamma_multiply(0.8));
                        painter.galley(area.min, galley, *color);
                    }
                }
                Mark::Handle { .. } => {}
            }
        }
        // Handles lie over the lines, so they can always be seen and taken.
        for mark in &self.marks {
            if let Mark::Handle { key, at, color, .. } = mark
                && let Some(p) = project(*at)
            {
                let hot = self.held.as_ref().is_some_and(|h| h.key == *key) || self.hover.as_ref() == Some(key);
                let radius = if hot { 8. } else { 6.5 };
                painter.circle_filled(p, radius, *color);
                painter.circle_stroke(p, radius, Stroke::new(2., if hot { Color32::WHITE } else { theme::PANEL }));
            }
        }
    }
}

/// What one `gizmo` function draws.
#[derive(Default)]
pub(super) struct Recording {
    pub marks: Vec<Mark>,
    file: String,
    held: Option<(String, Vec3)>,
}

impl Recording {
    pub fn start(&mut self, file: &str, tools: &Tools) {
        self.marks.clear();
        file.clone_into(&mut self.file);
        self.held = tools.held.as_ref().map(|h| (h.key.clone(), h.at));
    }
}

struct Draw;

pub(super) fn argument(lua: &Lua) -> mlua::Result<MultiValue> {
    Ok(MultiValue::from_vec(vec![Value::UserData(lua.create_userdata(Draw)?)]))
}

const OPTIONS: &[&str] = &["color", "width", "size", "closed", "rotation", "normal", "axis", "plane"];

struct Look {
    stroke: Stroke,
    size: Option<f32>,
}

fn look(options: Option<&Table>, what: &str) -> mlua::Result<Look> {
    let Some(t) = options else { return Ok(Look { stroke: Stroke::new(1.5, theme::ACCENT), size: None }) };
    tool::options(t, what, OPTIONS)?;
    let color = match t.get::<Value>("color")? {
        Value::Nil => theme::ACCENT,
        v => ink(tool::color(&v, &format!("{what}: color"))?),
    };
    let width = t.get::<Option<f32>>("width")?.unwrap_or(1.5).clamp(0.5, 20.);
    Ok(Look { stroke: Stroke::new(width, color), size: t.get::<Option<f32>>("size")?.map(|s| s.clamp(1., 100.)) })
}

fn vector(options: Option<&Table>, key: &str, what: &str) -> mlua::Result<Option<Vec3>> {
    match options.map(|t| t.get::<Value>(key)).transpose()? {
        None | Some(Value::Nil) => Ok(None),
        Some(v) => tool::vec3(&v, &format!("{what}: {key}")).map(Some),
    }
}

fn add(lua: &Lua, marks: impl IntoIterator<Item = Mark>) -> mlua::Result<()> {
    let host = host(lua)?;
    let mut recording = host.marks.borrow_mut();
    recording.marks.extend(marks);
    if recording.marks.len() > MAX_MARKS {
        return Err(rt(format!("a gizmo draws more than {MAX_MARKS} marks")));
    }
    Ok(())
}

fn ring(center: Vec3, a: Vec3, b: Vec3, stroke: Stroke) -> impl Iterator<Item = Mark> {
    let at = move |i: usize| {
        let (sin, cos) = (i as f32 / CIRCLE as f32 * std::f32::consts::TAU).sin_cos();
        center + a * cos + b * sin
    };
    (0..CIRCLE).map(move |i| Mark::Line(at(i), at(i + 1), stroke))
}

type Options = Option<Table>;

impl UserData for Draw {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("line", |lua, _, (a, b, o): (Value, Value, Options)| {
            let l = look(o.as_ref(), "draw:line")?;
            add(lua, [Mark::Line(tool::vec3(&a, "draw:line")?, tool::vec3(&b, "draw:line")?, l.stroke)])
        });
        methods.add_method("path", |lua, _, (points, o): (Table, Options)| {
            let l = look(o.as_ref(), "draw:path")?;
            let points: Vec<Vec3> = points.sequence_values::<Value>().map(|v| tool::vec3(&v?, "draw:path")).collect::<mlua::Result<_>>()?;
            let closed = o.as_ref().map_or(Ok(None), |t| t.get::<Option<bool>>("closed"))?.unwrap_or(false);
            add(lua, points.windows(2).map(|w| Mark::Line(w[0], w[1], l.stroke)))?;
            match (points.first(), points.last()) {
                (Some(a), Some(b)) if closed => add(lua, [Mark::Line(*b, *a, l.stroke)]),
                _ => Ok(()),
            }
        });
        methods.add_method("arrow", |lua, _, (a, b, o): (Value, Value, Options)| {
            let l = look(o.as_ref(), "draw:arrow")?;
            let (a, b) = (tool::vec3(&a, "draw:arrow")?, tool::vec3(&b, "draw:arrow")?);
            let way = b - a;
            let (dir, len) = (way.normalize_or_zero(), way.length());
            let side = dir.any_orthonormal_vector() * len * 0.08;
            let up = dir.cross(side);
            let neck = b - dir * len * 0.2;
            let tips = [side, -side, up, -up].map(|s| Mark::Line(b, neck + s, l.stroke));
            if len < 1e-6 {
                return Ok(());
            }
            add(lua, [Mark::Line(a, b, l.stroke)].into_iter().chain(tips))
        });
        methods.add_method("box", |lua, _, (center, size, o): (Value, Value, Options)| {
            let l = look(o.as_ref(), "draw:box")?;
            let (center, half) = (tool::vec3(&center, "draw:box")?, tool::vec3(&size, "draw:box")? * 0.5);
            let turn = match o.as_ref().map(|t| t.get::<Value>("rotation")).transpose()? {
                None | Some(Value::Nil) => engine::Quat::IDENTITY,
                Some(v) => tool::quat(&v, "draw:box: rotation")?,
            };
            let corner = |i: usize| {
                let sign = |bit: usize| if i & bit == 0 { -1. } else { 1. };
                center + turn * (half * Vec3::new(sign(1), sign(2), sign(4)))
            };
            // Two corners that differ in one bit share an edge.
            let edges = (0..8).flat_map(|i| [1, 2, 4].into_iter().filter(move |bit| i & bit == 0).map(move |bit| (i, i | bit)));
            add(lua, edges.map(|(a, b)| Mark::Line(corner(a), corner(b), l.stroke)))
        });
        methods.add_method("circle", |lua, _, (center, radius, o): (Value, f32, Options)| {
            let l = look(o.as_ref(), "draw:circle")?;
            let center = tool::vec3(&center, "draw:circle")?;
            let normal = vector(o.as_ref(), "normal", "draw:circle")?.map_or(Vec3::Y, |n| n.normalize_or(Vec3::Y));
            let (a, b) = normal.any_orthonormal_pair();
            add(lua, ring(center, a * radius, b * radius, l.stroke))
        });
        methods.add_method("sphere", |lua, _, (center, radius, o): (Value, f32, Options)| {
            let l = look(o.as_ref(), "draw:sphere")?;
            let c = tool::vec3(&center, "draw:sphere")?;
            let (x, y, z) = (Vec3::X * radius, Vec3::Y * radius, Vec3::Z * radius);
            add(lua, ring(c, x, y, l.stroke).chain(ring(c, y, z, l.stroke)).chain(ring(c, z, x, l.stroke)))
        });
        methods.add_method("point", |lua, _, (at, o): (Value, Options)| {
            let l = look(o.as_ref(), "draw:point")?;
            add(lua, [Mark::Dot(tool::vec3(&at, "draw:point")?, l.size.unwrap_or(4.), l.stroke.color)])
        });
        methods.add_method("text", |lua, _, (at, text, o): (Value, String, Options)| {
            let mut l = look(o.as_ref(), "draw:text")?;
            if o.as_ref().map(|t| t.contains_key("color")).transpose()? != Some(true) {
                l.stroke.color = theme::TEXT;
            }
            add(lua, [Mark::Text(tool::vec3(&at, "draw:text")?, text, l.size.unwrap_or(13.), l.stroke.color)])
        });
        methods.add_method("handle", |lua, _, (id, at, o): (String, Value, Options)| {
            let l = look(o.as_ref(), "draw:handle")?;
            let mut at = tool::vec3(&at, "draw:handle")?;
            let way = match (vector(o.as_ref(), "axis", "draw:handle")?, vector(o.as_ref(), "plane", "draw:handle")?) {
                (None, None) => Way::Free,
                (Some(axis), None) if axis.length_squared() > 1e-12 => Way::Axis(axis.normalize()),
                (None, Some(normal)) if normal.length_squared() > 1e-12 => Way::Plane(normal.normalize()),
                (Some(_), Some(_)) => return Err(rt("draw:handle: give an axis or a plane, not both")),
                _ => return Err(rt("draw:handle: the axis or the plane is a zero vector")),
            };
            let key = {
                let host = host(lua)?;
                let recording = host.marks.borrow();
                let key = format!("{}#{id}", recording.file);
                if let Some((held, place)) = &recording.held
                    && *held == key
                {
                    at = *place;
                    drop(recording);
                    add(lua, [Mark::Handle { key, at, color: l.stroke.color, way }])?;
                    return Ok((tool::vector(at), true));
                }
                key
            };
            add(lua, [Mark::Handle { key, at, color: l.stroke.color, way }])?;
            Ok((tool::vector(at), false))
        });
    }
}

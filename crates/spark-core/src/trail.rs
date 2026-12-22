//! Trails and lines: camera-facing ribbons.
//!
//! A trail is the `trail` component of an object (`obj:trail(...)`): every frame its world position is sampled, and the
//! recent samples become one ribbon that fades and narrows towards its tail. A line is a standalone polyline made by
//! `line.create(points)`; its points can be replaced with `line:set_points(points)`.
//!
//! Both are drawn the way particle emitters are: one transient object with a fixed-capacity mesh, a custom unlit
//! shader and vertex color/alpha in `normal` and `uv.x`. The capacity is
//! fixed so that [`crate::assets::Assets::update_mesh_vertices`] keeps the same vertex count for the whole life of the
//! ribbon.

use std::collections::BTreeMap;

use glam::Vec3;
use spark_reflect::{Reflect, ReflectEnum};

use crate::assets::{ImageData, MeshId, TextureId};
use crate::color::Color;
use crate::material::Material;
use crate::mesh::{MeshData, Vertex};
use crate::scene::{Object, ObjectId};
use crate::shader::ShaderId;
use crate::world::World;

/// Hard cap on the points of one trail. Fixed so the mesh can be updated in place; a quarter of a second at 60 Hz
/// already fits, and more samples would not be visible at gameplay scale.
pub const MAX_TRAIL_POINTS: usize = 256;
/// Hard cap on the points of one line: a long road or a path debug drawing still fits in 16 KB of vertices. A closed
/// line repeats its first point at the end, so it holds at most one fewer unique point.
pub const MAX_LINE_POINTS: usize = 1024;
/// A trail whose length is zero would have no tail: hold at least this long.
pub const MIN_TRAIL_SECONDS: f32 = 0.01;
/// A sample closer than this to the previous one adds no shape.
pub const MIN_SAMPLE_DISTANCE: f32 = 1e-4;
/// A tangent shorter than this is degenerate: use the fallback axis.
const MIN_TANGENT: f32 = 1e-8;
/// Vertex color and alpha travel in the normal and the integer part of `uv.x`, like particle vertices.
const SHADER: &str = "fn vertex(v: VertexInput) -> Fragment {
    var w = v;
    let a = floor(v.uv.x * 0.5);
    w.uv = vec2<f32>(v.uv.x - a * 2.0, v.uv.y);
    w.normal = vec3<f32>(0.0, 1.0, 0.0);
    var f = default_vertex(w);
    f.custom = vec4<f32>(v.normal, a / 255.0);
    return f;
}
fn fragment(f: Fragment) -> vec4<f32> {
    let t = textureSample(base_texture, base_sampler, f.uv);
    let a = t.a * f.custom.a;
    if (a < 0.004) {
        discard;
    }
    return vec4<f32>(t.rgb * f.custom.rgb, a);
}
";

/// How a ribbon faces the camera.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ReflectEnum)]
pub enum TrailAlign {
    /// The ribbon turns its face towards the camera (`align = "view"`): sword swings, exhausts, sparks.
    #[default]
    #[reflect(name = "view")]
    View,
    /// The ribbon lies flat on the ground (`align = "up"`): skid marks, footprints, tire tracks.
    #[reflect(name = "up")]
    Up,
}

impl TrailAlign {
    /// Parses the Luau and scene-file spelling.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "view" | "camera" | "billboard" => Some(Self::View),
            "up" | "ground" | "flat" => Some(Self::Up),
            _ => None,
        }
    }
}

/// A trail ribbon: the `trail` component of an object. Its samples are runtime state, so a saved scene keeps only the
/// look.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct TrailSpec {
    /// Seconds a sample stays in the ribbon.
    #[reflect(range = 0.0..=f32::MAX, clamp, unit = "s", step = 0.05)]
    pub length_seconds: f32,
    /// Width at the head, in metres.
    #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m", step = 0.01)]
    pub width: f32,
    /// Width at the tail, in metres (0 = a point).
    #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m", step = 0.01)]
    pub width_end: f32,
    /// Color at the head.
    pub color: Color,
    /// Color at the tail.
    pub color_end: Color,
    /// Texture (U across the ribbon, V along it); no texture = a plain white one.
    #[reflect(transient)]
    pub texture: Option<TextureId>,
    /// Smallest world distance between two samples, in metres.
    #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m", step = 0.01)]
    pub min_distance: f32,
    /// Camera-facing or lying on the ground.
    pub align: TrailAlign,
}

impl Default for TrailSpec {
    fn default() -> Self {
        Self {
            length_seconds: 0.5,
            width: 0.2,
            width_end: 0.0,
            color: Color::WHITE,
            color_end: Color::rgba(1.0, 1.0, 1.0, 0.0),
            texture: None,
            min_distance: 0.05,
            align: TrailAlign::View,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    position: Vec3,
    /// Seconds since the sample was taken.
    age: f32,
}

/// One running trail: the samples of an object's `trail` component and the object that draws them.
#[derive(Clone, Debug)]
pub struct Trail {
    /// The component value being sampled (synced from the object; see [`sync`]).
    pub spec: TrailSpec,
    /// Takes new samples while on; off keeps the ring of samples fading out.
    pub emitting: bool,
    samples: Vec<Sample>,
    drawn: Option<(ObjectId, MeshId)>,
}

impl Trail {
    /// Samples in the ribbon, oldest first.
    pub fn count(&self) -> usize {
        self.samples.len()
    }
}

/// Every trail of a world.
#[derive(Debug, Default)]
pub struct Trails {
    trails: BTreeMap<ObjectId, Trail>,
    shader: Option<ShaderId>,
    /// White texture shared by trails without one.
    texture: Option<TextureId>,
}

impl Trails {
    pub fn get(&self, owner: ObjectId) -> Option<&Trail> {
        self.trails.get(&owner)
    }

    pub fn get_mut(&mut self, owner: ObjectId) -> Option<&mut Trail> {
        self.trails.get_mut(&owner)
    }

    /// Moves the samples; returns the objects that draw them.
    pub(crate) fn shift(&mut self, by: Vec3) -> Vec<ObjectId> {
        for trail in self.trails.values_mut() {
            trail.samples.iter_mut().for_each(|s| s.position += by);
        }
        self.trails.values().filter_map(|t| t.drawn.map(|d| d.0)).collect()
    }

    pub fn len(&self) -> usize {
        self.trails.len()
    }

    pub fn is_empty(&self) -> bool {
        self.trails.is_empty()
    }
}

/// Gives an object a trail (replacing the one it has) and starts sampling.
pub fn attach(world: &mut World, owner: ObjectId, spec: TrailSpec) {
    let Some(o) = world.scene.get_mut(owner) else { return };
    o.trail = Some(spec);
    start(world, owner, spec);
}

fn start(world: &mut World, owner: ObjectId, spec: TrailSpec) {
    drop_runtime(world, owner);
    world.trails.trails.insert(owner, Trail { spec, emitting: true, samples: Vec::new(), drawn: None });
}

/// Starts the runtime of a trail component that has none yet (a saved trail is sampled from the next frame on, but a
/// script that reads its handle first may set `emitting` or `count` before that frame).
pub fn ensure(world: &mut World, owner: ObjectId, spec: TrailSpec) {
    if !world.trails.trails.contains_key(&owner) {
        start(world, owner, spec);
    }
}

/// Removes the trail of an object with its component and its ribbon.
pub fn remove(world: &mut World, owner: ObjectId) -> bool {
    let had = match world.scene.get_mut(owner) {
        Some(o) => {
            let had = o.trail.is_some();
            o.trail = None;
            had
        }
        None => false,
    };
    drop_runtime(world, owner) | had
}

/// The ribbon is a separate world-space root, not a child of its owner.
pub(crate) fn drop_runtime(world: &mut World, owner: ObjectId) -> bool {
    let Some(t) = world.trails.trails.remove(&owner) else { return false };
    if let Some((id, mesh)) = t.drawn {
        if world.scene.contains(id) {
            world.destroy_object(id);
        }
        world.assets.free_mesh(mesh);
    }
    true
}

/// Brings the running trails in line with the `trail` components: a saved trail starts with its scene, an edited
/// component reaches the running trail, and one whose component is gone stops and fades out.
pub fn sync(world: &mut World) {
    let wanted: Vec<(ObjectId, TrailSpec)> = world.scene.runtime_objects().filter_map(|(id, o)| o.trail.map(|s| (id, s))).collect();
    for (id, spec) in wanted {
        match world.trails.trails.get_mut(&id) {
            Some(t) if t.spec == spec => {}
            Some(t) => t.spec = spec,
            None => start(world, id, spec),
        }
    }
    for (id, t) in &mut world.trails.trails {
        if world.scene.get(*id).is_none_or(|o| o.trail.is_none()) {
            t.emitting = false;
        }
    }
}

/// Forgets every trail and line (the objects go with the scene).
pub fn clear(world: &mut World) {
    world.trails = Trails::default();
    world.lines = Lines::default();
}

/// A successful rewind replaced the whole scene, including the transient ribbon objects.
/// Release just their private buffers: retiring old object ids against the restored scene is wrong.
/// Line handles belong to the script, so keep their points and let the next update redraw them.
pub(crate) fn after_restore(world: &mut World) {
    for trail in world.trails.trails.values() {
        if let Some((_, mesh)) = trail.drawn {
            world.assets.free_mesh(mesh);
        }
    }
    world.trails.trails.clear();
    for line in world.lines.lines.values_mut() {
        if let Some((_, mesh)) = line.drawn.take() {
            world.assets.free_mesh(mesh);
        }
    }
}

/// Samples the trails and rebuilds their ribbons. Lines are rebuilt from their points every frame. Runs in the
/// particles phase, after the camera has moved.
pub fn update(world: &mut World, dt: f32) {
    if !dt.is_finite() || dt < 0.0 {
        return;
    }
    sync(world);
    if !world.trails.is_empty() {
        update_trails(world, dt);
    }
    if !world.lines.is_empty() {
        update_lines(world);
    }
}

fn update_trails(world: &mut World, dt: f32) {
    let owners: Vec<ObjectId> = world.trails.trails.keys().copied().collect();
    for owner in owners {
        let exists = world.scene.contains(owner);
        let shown = exists && world.scene.is_visible(owner);
        let here = exists.then(|| world.scene.world_matrix(owner).transform_point3(Vec3::ZERO));
        let Some(t) = world.trails.trails.get_mut(&owner) else { continue };
        if t.emitting
            && shown
            && let Some(here) = here
        {
            let far = t.spec.min_distance.max(MIN_SAMPLE_DISTANCE);
            let last = t.samples.last().map(|s| s.position);
            if last.is_none_or(|p| p.distance(here) >= far) {
                if t.samples.len() >= MAX_TRAIL_POINTS {
                    t.samples.remove(0);
                }
                t.samples.push(Sample { position: here, age: 0.0 });
            }
        }
        for sample in &mut t.samples {
            sample.age += dt;
        }
        let life = t.spec.length_seconds.max(MIN_TRAIL_SECONDS);
        t.samples.retain(|s| s.age <= life);
        while t.samples.len() > MAX_TRAIL_POINTS {
            t.samples.remove(0);
        }
        if t.samples.is_empty() && world.scene.get(owner).is_none_or(|o| o.trail.is_none()) {
            drop_runtime(world, owner);
            continue;
        }
        draw_trail(world, owner, shown);
    }
}

fn draw_trail(world: &mut World, owner: ObjectId, shown: bool) {
    let camera = world.scene.camera.position;
    let cam_right = world.scene.camera.right();
    let (id, mesh) = match world.trails.get(owner).and_then(|t| t.drawn) {
        Some(drawn) => drawn,
        None => {
            let (object, mesh) = create_drawing(world, "trail");
            if let Some(trail) = world.trails.get_mut(owner) {
                trail.drawn = Some((object, mesh));
            }
            (object, mesh)
        }
    };
    let Some((spec, samples)) = world.trails.get(owner).map(|t| (t.spec, t.samples.clone())) else { return };
    let life = spec.length_seconds.max(MIN_TRAIL_SECONDS);
    let texture = texture_for(world, spec.texture, true);
    let mut vertices = vec![Vertex::default(); MAX_TRAIL_POINTS * 2];
    let mut last = (Vec3::ZERO, Vec3::ZERO);
    let n = samples.len().min(MAX_TRAIL_POINTS);
    for (i, sample) in samples.iter().take(n).enumerate() {
        let point = sample.position;
        let previous = if i > 0 { samples[i - 1].position } else { point };
        let next = if i + 1 < n { samples[i + 1].position } else { point };
        let side = ribbon_side(next - previous, spec.align, point, camera, cam_right);
        let k = (sample.age / life).clamp(0.0, 1.0);
        let half = (spec.width + (spec.width_end - spec.width) * k).max(0.0) * 0.5;
        let color = spec.color.lerp(spec.color_end, k);
        let (left, right) = (point - side * half, point + side * half);
        last = (left, right);
        push_ribbon_pair(&mut vertices, i, left, right, color, [0.0, k], [1.0, k]);
    }
    // Unused pairs fade out where the tail is, so the ribbon has no square end and no spike back to the origin.
    for i in n..MAX_TRAIL_POINTS {
        push_ribbon_pair(&mut vertices, i, last.0, last.1, Color::rgba(0.0, 0.0, 0.0, 0.0), [0.0, 1.0], [1.0, 1.0]);
    }
    let visible = shown && n >= 2;
    finish_drawing(world, id, mesh, vertices, texture, visible);
}

/// A line created by a script: a polyline with one width, color and texture.
#[derive(Clone, Debug, PartialEq)]
pub struct LineSpec {
    /// Points of the polyline, in world space. A closed one uses at most [`MAX_LINE_POINTS`] - 1 points.
    pub points: Vec<Vec3>,
    /// Width of the ribbon, in metres.
    pub width: f32,
    /// Color of the ribbon.
    pub color: Color,
    /// Joins the last point back to the first.
    pub closed: bool,
    /// Texture (U across the ribbon, V along it); no texture = a plain white one.
    pub texture: Option<TextureId>,
    /// The ribbon faces the camera (false = lies on the ground).
    pub camera_facing: bool,
}

impl Default for LineSpec {
    fn default() -> Self {
        Self { points: Vec::new(), width: 0.1, color: Color::WHITE, closed: false, texture: None, camera_facing: true }
    }
}

#[derive(Clone, Debug)]
struct LineRun {
    spec: LineSpec,
    drawn: Option<(ObjectId, MeshId)>,
}

/// Every line of a world.
#[derive(Debug, Default)]
pub struct Lines {
    lines: BTreeMap<u64, LineRun>,
    next: u64,
    shader: Option<ShaderId>,
    texture: Option<TextureId>,
}

impl Lines {
    /// Moves the points; returns the objects that draw them.
    pub(crate) fn shift(&mut self, by: Vec3) -> Vec<ObjectId> {
        for line in self.lines.values_mut() {
            line.spec.points.iter_mut().for_each(|p| *p += by);
        }
        self.lines.values().filter_map(|l| l.drawn.map(|d| d.0)).collect()
    }

    pub fn get(&self, id: u64) -> Option<&LineSpec> {
        self.lines.get(&id).map(|l| &l.spec)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut LineSpec> {
        self.lines.get_mut(&id).map(|l| &mut l.spec)
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// Makes a line and returns its handle.
pub fn add_line(world: &mut World, spec: LineSpec) -> u64 {
    world.lines.next += 1;
    let id = world.lines.next;
    world.lines.lines.insert(id, LineRun { spec, drawn: None });
    id
}

/// Replaces the points of a line; `false` when the handle is gone.
pub fn set_line_points(world: &mut World, id: u64, points: Vec<Vec3>) -> bool {
    let Some(line) = world.lines.lines.get_mut(&id) else { return false };
    line.spec.points = points;
    true
}

/// Removes a line and its ribbon; `false` when the handle is gone.
pub fn remove_line(world: &mut World, id: u64) -> bool {
    let Some(line) = world.lines.lines.remove(&id) else { return false };
    if let Some((object, mesh)) = line.drawn {
        if world.scene.contains(object) {
            world.destroy_object(object);
        }
        world.assets.free_mesh(mesh);
    }
    true
}

fn update_lines(world: &mut World) {
    let ids: Vec<u64> = world.lines.lines.keys().copied().collect();
    for id in ids {
        let drawn = world.lines.lines.get(&id).and_then(|line| line.drawn);
        let Some(spec) = world.lines.lines.get(&id).map(|line| line.spec.clone()) else { continue };
        let (object, mesh) = match drawn {
            Some(drawn) => drawn,
            None => {
                let (object, mesh) = create_drawing(world, "line");
                if let Some(line) = world.lines.lines.get_mut(&id) {
                    line.drawn = Some((object, mesh));
                }
                (object, mesh)
            }
        };
        let camera = world.scene.camera.position;
        let cam_right = world.scene.camera.right();
        let points: Vec<Vec3> = spec.points.iter().copied().filter(|p| p.is_finite()).collect();
        let closed = spec.closed && points.len() >= 3;
        let n = if closed { points.len().min(MAX_LINE_POINTS - 1) } else { points.len().min(MAX_LINE_POINTS) };
        let count = if closed { n + 1 } else { n };
        let mut vertices = vec![Vertex::default(); MAX_LINE_POINTS * 2];
        let mut last = (Vec3::ZERO, Vec3::ZERO);
        for i in 0..count {
            let index = if i == n { 0 } else { i };
            let point = points[index];
            let previous = if closed {
                points[(index + n - 1) % n]
            } else if index > 0 {
                points[index - 1]
            } else {
                point
            };
            let next = if closed {
                points[(index + 1) % n]
            } else if index + 1 < n {
                points[index + 1]
            } else {
                point
            };
            let align = if spec.camera_facing { TrailAlign::View } else { TrailAlign::Up };
            let side = ribbon_side(next - previous, align, point, camera, cam_right);
            let half = spec.width.max(0.0) * 0.5;
            let v = if count > 1 { i as f32 / (count - 1) as f32 } else { 0.0 };
            let (left, right) = (point - side * half, point + side * half);
            last = (left, right);
            push_ribbon_pair(&mut vertices, i, left, right, spec.color, [0.0, v], [1.0, v]);
        }
        for i in count..MAX_LINE_POINTS {
            push_ribbon_pair(&mut vertices, i, last.0, last.1, Color::rgba(0.0, 0.0, 0.0, 0.0), [0.0, 1.0], [1.0, 1.0]);
        }
        let texture = texture_for(world, spec.texture, false);
        finish_drawing(world, object, mesh, vertices, texture, count >= 2);
    }
}

/// Camera-facing (or ground-aligned) side vector of a ribbon at `point`.
fn ribbon_side(tangent: Vec3, align: TrailAlign, point: Vec3, camera: Vec3, fallback: Vec3) -> Vec3 {
    let tangent = tangent.normalize_or(fallback);
    let reference = match align {
        TrailAlign::View => (camera - point).normalize_or(fallback),
        TrailAlign::Up => Vec3::Y,
    };
    let side = tangent.cross(reference);
    if side.length_squared() > MIN_TANGENT * MIN_TANGENT { side.normalize() } else { fallback }
}

/// Color and alpha of a ribbon vertex, in the encoding the ribbon shader decodes.
fn push_ribbon_pair(vertices: &mut [Vertex], index: usize, left: Vec3, right: Vec3, color: Color, left_uv: [f32; 2], right_uv: [f32; 2]) {
    let rgb = color.to_linear();
    let alpha = (color.a.clamp(0.0, 1.0) * 255.0).round() * 2.0;
    let at = |position: Vec3, uv: [f32; 2]| Vertex {
        position: position.to_array(),
        normal: [rgb[0], rgb[1], rgb[2]],
        uv: [uv[0] + alpha, uv[1]],
        ..Default::default()
    };
    vertices[index * 2] = at(left, left_uv);
    vertices[index * 2 + 1] = at(right, right_uv);
}

fn ribbon_indices(points: usize) -> Vec<u32> {
    (0..points as u32 - 1).flat_map(|i| [i * 2, i * 2 + 1, i * 2 + 3, i * 2, i * 2 + 3, i * 2 + 2]).collect()
}

/// Makes the transient object and the fixed mesh that will draw a ribbon.
fn create_drawing(world: &mut World, kind: &str) -> (ObjectId, MeshId) {
    let points = if kind == "line" { MAX_LINE_POINTS } else { MAX_TRAIL_POINTS };
    let vertices = vec![Vertex::default(); points * 2];
    let indices = ribbon_indices(points);
    let mesh = world.assets.add_mesh(MeshData::new(vertices, indices));
    let mut object = Object::empty();
    object.name = if kind == "line" { "(line)".into() } else { "(trail)".into() };
    object.transient = true;
    let object = world.scene.add(object);
    let mut material = Material::color(Color::WHITE);
    material.unlit = true;
    material.double_sided = true;
    material.cast_shadow = false;
    material.blend = crate::material::BlendMode::Alpha;
    world.scene[object].material = material;
    world.set_mesh(object, mesh);
    (object, mesh)
}

/// The white texture for ribbons without one, made once per collection.
fn texture_for(world: &mut World, wanted: Option<TextureId>, trail: bool) -> TextureId {
    if let Some(texture) = wanted {
        return texture;
    }
    let spare = if trail { world.trails.texture } else { world.lines.texture };
    if let Some(texture) = spare {
        return texture;
    }
    let texture = world.assets.add_texture(ImageData::solid(Color::WHITE));
    if trail {
        world.trails.texture = Some(texture);
    } else {
        world.lines.texture = Some(texture);
    }
    texture
}

fn finish_drawing(world: &mut World, object: ObjectId, mesh: MeshId, vertices: Vec<Vertex>, texture: TextureId, visible: bool) {
    world.assets.update_mesh_vertices(mesh, vertices);
    let shader = world
        .trails
        .shader
        .or(world.lines.shader)
        .or_else(|| world.assets.add_shader("spark ribbons", SHADER).map_err(|m| log::error!("{m}")).ok());
    world.trails.shader = shader;
    world.lines.shader = shader;
    let stale = world.scene[object].material.texture != Some(texture) || world.scene[object].material.shader != shader;
    if stale {
        let mut material = Material::color(Color::WHITE);
        material.unlit = true;
        material.double_sided = true;
        material.cast_shadow = false;
        material.blend = crate::material::BlendMode::Alpha;
        material.texture = Some(texture);
        material.shader = shader;
        world.scene[object].material = material;
    }
    let bounds =
        crate::mesh::Aabb::from_points(world.assets.mesh(mesh).into_iter().flat_map(|m| &m.vertices[..]).map(|v| v.position.into()));
    world.scene[object].local_bounds = bounds;
    world.scene[object].visible = visible;
}

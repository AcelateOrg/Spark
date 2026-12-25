//! Levels shaped from solid forms: the `solid` component.
//!
//! A solid is a closed body of flat faces that a tool or a script pushes, pulls, splits and paints ([`SolidShape`]). A solid
//! that is the child of another one can join it, cut a hole in it or leave only what both share ([`SolidMode`]). [`sync`]
//! makes the mesh of the object, one helper per extra material, and the triangles physics uses.

mod csg;
mod flat;
mod forms;
mod shape;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use spark_reflect::{Reflect, ReflectEnum};

pub use shape::{Face, MAX_CORNERS, SharedShape, SolidShape};

use crate::mesh::Vertex;
use crate::scene::{Object, ObjectId, Scene};
use crate::{Aabb, Color, Mat4, Material, MeshData, MeshId, Vec2, Vec3, World};

/// Solids inside of solids that are looked at.
const DEEPEST: usize = 16;

/// What a solid does to the solid it is a child of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, ReflectEnum)]
pub enum SolidMode {
    /// Nothing: it is a body of its own.
    #[default]
    #[reflect(name = "separate")]
    Separate,
    /// Becomes one body with it.
    #[reflect(name = "join")]
    Join,
    /// Cuts a hole: a door, a window, a tunnel.
    #[reflect(name = "cut")]
    Cut,
    /// Leaves only what is inside of both.
    #[reflect(name = "common")]
    Common,
}

/// A material for some faces of a solid.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct SolidPaint {
    pub name: String,
    pub color: Color,
    #[reflect(asset = "texture")]
    pub texture: String,
    #[reflect(asset = "texture")]
    pub normal_map: String,
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01)]
    pub metallic: f32,
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01)]
    pub roughness: f32,
    pub emissive: Color,
    /// Name of what it is made of, for steps and hits; empty is what the body says.
    pub surface: String,
}

impl Default for SolidPaint {
    fn default() -> Self {
        Self {
            name: String::new(),
            color: Color::WHITE,
            texture: String::new(),
            normal_map: String::new(),
            metallic: 0.0,
            roughness: 0.9,
            emissive: Color::BLACK,
            surface: String::new(),
        }
    }
}

/// A form made of flat faces that can be reshaped, joined and cut.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct Solid {
    /// What it does to the solid it is a child of.
    pub mode: SolidMode,
    /// Metres one repeat of a texture covers.
    #[reflect(unit = "m", range = 0.01..=1000.0, clamp, step = 0.1)]
    pub tile: f32,
    /// Faces that meet at a smaller angle than this are shaded as one round surface; 0 = every edge is sharp.
    #[reflect(unit = "deg", range = 0.0..=180.0, clamp, step = 1.0)]
    pub smooth: f32,
    /// Materials for single faces. Faces without one have the material of the object.
    pub paints: Vec<SolidPaint>,
    /// Points and faces, a line each.
    #[reflect(hidden)]
    pub shape: SharedShape,
}

impl Default for Solid {
    fn default() -> Self {
        let shape = SolidShape::cuboid(Vec3::ONE).unwrap_or_default().into();
        Self { mode: SolidMode::Separate, tile: 1.0, smooth: 0.0, paints: Vec::new(), shape }
    }
}

/// Everything the form of a solid depends on.
#[derive(Clone, PartialEq)]
struct Recipe {
    shape: SharedShape,
    tile: f32,
    smooth: f32,
    children: Vec<(SolidMode, Mat4, Recipe)>,
}

impl Recipe {
    fn hash(&self, h: &mut impl Hasher) {
        // The place of the shape in memory is enough: equal ones at other places are only not shared.
        (Arc::as_ptr(&self.shape.0) as usize).hash(h);
        (self.tile.to_bits(), self.smooth.to_bits(), self.children.len()).hash(h);
        for (mode, m, child) in &self.children {
            mode.hash(h);
            m.to_cols_array().map(f32::to_bits).hash(h);
            child.hash(h);
        }
    }

    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shape.0, &other.shape.0)
            && self.tile == other.tile
            && self.smooth == other.smooth
            && self.children.len() == other.children.len()
            && self.children.iter().zip(&other.children).all(|(a, b)| a.0 == b.0 && a.1 == b.1 && a.2.same(&b.2))
    }

    fn polygons(&self) -> Result<Vec<csg::Polygon>, String> {
        let mut own = self.shape.polygons(self.smooth, self.tile.max(0.01));
        for (mode, m, child) in &self.children {
            let join = match mode {
                SolidMode::Join => csg::Join::Union,
                SolidMode::Cut => csg::Join::Subtract,
                SolidMode::Common => csg::Join::Common,
                SolidMode::Separate => continue,
            };
            own = csg::combine(own, moved(child.polygons()?, m), join)?;
        }
        Ok(own)
    }
}

/// The polygons of a child in the space of its parent. They are no faces of the parent.
fn moved(polygons: Vec<csg::Polygon>, m: &Mat4) -> Vec<csg::Polygon> {
    let (exact, normals, mirrored) = (m.as_dmat4(), m.inverse().transpose(), m.determinant() < 0.0);
    let place = |p: csg::Polygon| {
        let mut corners = p.corners;
        for c in &mut corners {
            c.at = exact.transform_point3(c.at);
            c.normal = normals.transform_vector3(c.normal).normalize_or(c.normal);
        }
        if mirrored {
            corners.reverse();
        }
        csg::Polygon::new(corners, p.paint, None)
    };
    polygons.into_iter().filter_map(place).collect()
}

/// A form that was made, shared by all objects with the same recipe.
struct Form {
    recipe: Recipe,
    used: usize,
    /// A mesh per paint. The first one always exists, for the material of the object.
    parts: Vec<(u32, MeshId)>,
    body: Arc<SolidBody>,
    problem: Option<String>,
}

/// All triangles of a solid, for physics, picking and tools.
#[derive(Clone, Debug, Default)]
pub struct SolidBody {
    pub points: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    /// For every triangle the paint, and the face of the solid's own shape it is a part of.
    pub origin: Vec<(u32, Option<u32>)>,
    pub bounds: Aabb,
}

/// Where a ray meets a solid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolidHit {
    pub distance: f32,
    pub normal: Vec3,
    pub paint: u32,
    /// `None` on a side that another solid made.
    pub face: Option<u32>,
}

impl SolidBody {
    fn corners(&self, t: [u32; 3]) -> [Vec3; 3] {
        t.map(|i| self.points[i as usize])
    }

    /// The nearest triangle on a ray, in the space of the object. Both sides count.
    pub fn raycast(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<SolidHit> {
        let mut best: Option<SolidHit> = None;
        for (t, (paint, face)) in self.triangles.iter().zip(&self.origin) {
            let [a, b, c] = self.corners(*t);
            if let Some(distance) = crate::pick::ray_tri(origin, dir, a, b, c)
                && distance < best.map_or(max, |h| h.distance)
            {
                let normal = (b - a).cross(c - a).normalize_or_zero();
                best = Some(SolidHit { distance, normal, paint: *paint, face: *face });
            }
        }
        best
    }

    /// Paint of the triangle nearest to a point.
    fn paint_at(&self, point: Vec3) -> Option<u32> {
        let far = |t: &[u32; 3]| {
            let [a, b, c] = self.corners(*t);
            nearest(point, a, b, c).distance_squared(point)
        };
        let best = self.triangles.iter().zip(&self.origin).map(|(t, o)| (far(t), o.0)).min_by(|a, b| a.0.total_cmp(&b.0));
        best.map(|b| b.1)
    }
}

/// The point of a triangle that is closest to `p`.
fn nearest(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let n = (b - a).cross(c - a);
    let inside = |a: Vec3, b: Vec3| n.cross(b - a).dot(p - a) >= 0.0;
    if n != Vec3::ZERO && inside(a, b) && inside(b, c) && inside(c, a) {
        return p - n * ((p - a).dot(n) / n.length_squared());
    }
    let on = |a: Vec3, b: Vec3| a + (b - a) * ((p - a).dot(b - a) / (b - a).length_squared().max(1e-12)).clamp(0.0, 1.0);
    let far = |q: &Vec3| q.distance_squared(p);
    [on(a, b), on(b, c), on(c, a)].into_iter().min_by(|a, b| far(a).total_cmp(&far(b))).unwrap_or(a)
}

/// The mesh of every paint a shape uses.
pub fn meshes(shape: &SolidShape, tile: f32, smooth: f32) -> Result<BTreeMap<u32, MeshData>, String> {
    let recipe = Recipe { shape: shape.clone().into(), tile, smooth, children: Vec::new() };
    build(&recipe).map(|b| b.0)
}

/// The meshes per paint and the triangles of all.
fn build(recipe: &Recipe) -> Result<(BTreeMap<u32, MeshData>, SolidBody), String> {
    let mut polygons = recipe.polygons()?;
    // A shape by itself has no faces that end in the middle of another one's side.
    if !recipe.children.is_empty() {
        csg::seal(&mut polygons);
    }
    let mut meshes: BTreeMap<u32, MeshData> = BTreeMap::new();
    let mut body = SolidBody::default();
    let mut index: HashMap<[u32; 3], u32> = HashMap::new();
    for p in &polygons {
        let points: Vec<_> = p.corners.iter().map(|c| c.at).collect();
        let triangles = flat::triangles(&points, p.normal);
        let mesh = meshes.entry(p.paint).or_default();
        let first = mesh.vertices.len() as u32;
        mesh.vertices.extend(p.corners.iter().map(|c| Vertex::new(c.at.as_vec3(), c.normal, c.uv.to_array())));
        mesh.indices.extend(triangles.iter().flatten().map(|i| i + first));
        let shared: Vec<u32> = points
            .iter()
            .map(|q| {
                let q = q.as_vec3();
                *index.entry(q.to_array().map(|v| (v + 0.0).to_bits())).or_insert_with(|| {
                    body.points.push(q);
                    body.points.len() as u32 - 1
                })
            })
            .collect();
        body.triangles.extend(triangles.iter().map(|t| t.map(|i| shared[i as usize])));
        body.origin.resize(body.triangles.len(), (p.paint, p.face));
    }
    body.bounds = body.points.iter().fold(Aabb::EMPTY, |b, p| b.union(&Aabb::new(*p, *p)));
    Ok((meshes, body))
}

struct Placed {
    /// `None` for a solid that only changes its parent.
    form: Option<u64>,
    /// Helpers that draw the other paints.
    helpers: Vec<ObjectId>,
    paints: Vec<SolidPaint>,
}

/// What the `solid` components of a world made.
#[derive(Default)]
pub struct SolidWorld {
    placed: BTreeMap<ObjectId, Placed>,
    forms: HashMap<u64, Form>,
    /// The mesh for the material of the object, and its form.
    meshes: HashMap<MeshId, u64>,
    /// Helpers and the solid they belong to.
    owners: BTreeMap<ObjectId, ObjectId>,
    next: u64,
    /// Hash of a recipe to forms that have it.
    known: HashMap<u64, Vec<u64>>,
    seen: Option<u64>,
}

impl std::fmt::Debug for SolidWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SolidWorld").field("solids", &self.placed.len()).field("forms", &self.forms.len()).finish()
    }
}

impl SolidWorld {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    fn form(&self, id: ObjectId) -> Option<&Form> {
        self.forms.get(&self.placed.get(&id)?.form?)
    }

    /// The triangles of a solid in the space of its object. A solid that only changes its parent has none.
    pub fn body(&self, id: ObjectId) -> Option<&Arc<SolidBody>> {
        self.form(id).map(|f| &f.body)
    }

    /// The triangles of the solid whose object has this mesh.
    pub fn body_of(&self, mesh: MeshId) -> Option<&SolidBody> {
        self.meshes.get(&mesh).and_then(|f| self.forms.get(f)).map(|f| &*f.body)
    }

    /// Why a solid could not be made.
    pub fn problem(&self, id: ObjectId) -> Option<&str> {
        self.form(id)?.problem.as_deref()
    }

    /// Whether the mesh of this object is made by its `solid` component.
    pub fn draws(&self, id: ObjectId) -> bool {
        self.placed.contains_key(&id)
    }

    /// The solid a helper draws a part of.
    pub fn owner(&self, helper: ObjectId) -> Option<ObjectId> {
        self.owners.get(&helper).copied()
    }
}

/// Whether a solid is a part of its parent and not a body of its own.
pub fn is_part(scene: &Scene, id: ObjectId) -> bool {
    let Some(o) = scene.get(id) else { return false };
    let joins = o.solid.as_ref().is_some_and(|s| s.mode != SolidMode::Separate);
    joins && o.parent().and_then(|p| scene.get(p)).is_some_and(|p| p.solid.is_some())
}

fn recipe(scene: &Scene, id: ObjectId, depth: usize) -> Option<Recipe> {
    let o = scene.get(id)?;
    let solid = o.solid.as_ref()?;
    let mut children = Vec::new();
    if depth < DEEPEST {
        for child in &o.children {
            let Some(c) = scene.get(*child).filter(|c| c.visible) else { continue };
            let Some(mode) = c.solid.as_ref().map(|s| s.mode).filter(|m| *m != SolidMode::Separate) else { continue };
            let m = c.local_matrix();
            if m.determinant().abs() > 1e-12
                && let Some(r) = recipe(scene, *child, depth + 1)
            {
                children.push((mode, m, r));
            }
        }
    }
    Some(Recipe { shape: solid.shape.clone(), tile: solid.tile, smooth: solid.smooth, children })
}

/// Makes what changed since the last call. Costs one comparison when nothing did.
pub fn sync(world: &mut World) {
    if world.solids.seen == Some(world.scene.revision()) {
        return;
    }
    let owners: Vec<ObjectId> = world.scene.runtime_objects().filter(|(_, o)| o.solid.is_some()).map(|(id, _)| id).collect();
    if owners.is_empty() && world.solids.placed.is_empty() {
        world.solids.seen = Some(world.scene.revision());
        return;
    }
    let mut touched = Vec::new();
    let mut unused = Vec::new();
    let live: BTreeSet<ObjectId> = owners.iter().copied().collect();
    let gone: Vec<ObjectId> = world.solids.placed.keys().filter(|id| !live.contains(id)).copied().collect();
    for id in gone {
        let Some(old) = world.solids.placed.remove(&id) else { continue };
        drop_helpers(world, old.helpers);
        unused.extend(old.form);
        if world.scene.contains(id) {
            touched.push((id, old.form));
            show(world, id, None);
        }
    }
    let changed = plan(world, &owners);
    let recipes: Vec<Recipe> = changed.iter().filter_map(|c| c.1.clone()).collect();
    let made = make(world, &recipes);
    let mut made = made.into_iter();
    for (id, recipe) in changed {
        let form = recipe.and_then(|_| made.next());
        let old = world.solids.placed.remove(&id);
        let before = old.as_ref().and_then(|o| o.form);
        if let Some(form) = form.and_then(|f| world.solids.forms.get_mut(&f)) {
            form.used += 1;
        }
        unused.extend(before);
        touched.extend([(id, before), (id, form)]);
        drop_helpers(world, old.map(|o| o.helpers).unwrap_or_default());
        world.solids.placed.insert(id, Placed { form, helpers: Vec::new(), paints: Vec::new() });
        show(world, id, form);
        paint(world, id);
    }
    for id in owners {
        follow(world, id);
    }
    for (id, form) in touched {
        let Some(b) = form.and_then(|f| world.solids.forms.get(&f)).map(|f| f.body.bounds).filter(|b| !b.is_empty()) else { continue };
        let b = b.transform(&world.scene.world_matrix(id));
        crate::nav::refresh(world, b.min, b.max);
    }
    for id in unused {
        release(world, id);
    }
    world.solids.seen = Some(world.scene.revision());
}

/// The solids whose form is not the one they have, with what it is to be made of.
fn plan(world: &World, owners: &[ObjectId]) -> Vec<(ObjectId, Option<Recipe>)> {
    let mut out = Vec::new();
    for &id in owners {
        let new = if is_part(&world.scene, id) { None } else { recipe(&world.scene, id, 0) };
        let old = world.solids.placed.get(&id);
        let same = match (old.map(|p| p.form), &new) {
            (Some(None), None) => true,
            (Some(Some(form)), Some(new)) => world.solids.forms.get(&form).is_some_and(|f| f.recipe.same(new)),
            _ => false,
        };
        if !same {
            out.push((id, new));
        }
    }
    out
}

/// Finds or makes the form of every recipe.
fn make(world: &mut World, recipes: &[Recipe]) -> Vec<u64> {
    let hash = |r: &Recipe| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        r.hash(&mut h);
        h.finish()
    };
    let hashes: Vec<u64> = recipes.iter().map(hash).collect();
    let find = |world: &World, i: usize| {
        let list = world.solids.known.get(&hashes[i])?;
        list.iter().copied().find(|f| world.solids.forms.get(f).is_some_and(|f| f.recipe.same(&recipes[i])))
    };
    let mut wanted: Vec<usize> = Vec::new();
    for i in 0..recipes.len() {
        if find(world, i).is_none() && !wanted.iter().any(|w| hashes[*w] == hashes[i] && recipes[*w].same(&recipes[i])) {
            wanted.push(i);
        }
    }
    let built = crate::tasks::map(&wanted, 1, |i| build(&recipes[*i]));
    for (&i, result) in wanted.iter().zip(built) {
        let ((mut meshes, body), problem) = match result {
            Ok(made) => (made, None),
            Err(e) => {
                log::error!("solid: {e}");
                // The solid itself is better than nothing.
                let plain = Recipe { children: Vec::new(), ..recipes[i].clone() };
                (build(&plain).unwrap_or_default(), Some(e))
            }
        };
        let mut parts = vec![(0, world.assets.add_mesh(meshes.remove(&0).unwrap_or_default()))];
        parts.extend(meshes.into_iter().map(|(paint, mesh)| (paint, world.assets.add_mesh(mesh))));
        world.solids.next += 1;
        let id = world.solids.next;
        world.solids.meshes.insert(parts[0].1, id);
        world.solids.forms.insert(id, Form { recipe: recipes[i].clone(), used: 0, parts, body: Arc::new(body), problem });
        world.solids.known.entry(hashes[i]).or_default().push(id);
    }
    (0..recipes.len()).filter_map(|i| find(world, i)).collect()
}

fn release(world: &mut World, id: u64) {
    let Some(form) = world.solids.forms.get_mut(&id) else { return };
    form.used = form.used.saturating_sub(1);
    if form.used > 0 {
        return;
    }
    if let Some(form) = world.solids.forms.remove(&id) {
        for (_, mesh) in form.parts {
            world.solids.meshes.remove(&mesh);
            world.assets.free_mesh(mesh);
        }
    }
    world.solids.known.retain(|_, list| {
        list.retain(|f| *f != id);
        !list.is_empty()
    });
}

fn drop_helpers(world: &mut World, helpers: Vec<ObjectId>) {
    for id in helpers {
        world.solids.owners.remove(&id);
        if world.scene.contains(id) {
            world.destroy_object(id);
        }
    }
}

/// Gives the object the mesh of its form.
fn show(world: &mut World, id: ObjectId, form: Option<u64>) {
    let form = form.and_then(|f| world.solids.forms.get(&f));
    let (mesh, bounds) = form.map_or((None, Aabb::EMPTY), |f| (Some(f.parts[0].1), f.body.bounds));
    let Some(o) = world.scene.get_mut(id) else { return };
    o.mesh = mesh;
    o.lod.clear();
    o.local_bounds = bounds;
}

/// Makes a helper for every paint the form uses besides the material of the object.
fn paint(world: &mut World, id: ObjectId) {
    let Some(paints) = world.scene.get(id).and_then(|o| o.solid.as_ref()).map(|s| s.paints.clone()) else { return };
    let parts = world.solids.form(id).map(|f| f.parts[1..].to_vec()).unwrap_or_default();
    let mut helpers = Vec::with_capacity(parts.len());
    for (number, mesh) in parts {
        // A face with a paint that does not exist looks like the rest.
        let material = match paints.get(number as usize - 1) {
            Some(p) => material(world, p),
            None => world.scene[id].material,
        };
        let bounds = world.assets.mesh_bounds(mesh);
        let helper = world.scene.add(Object { name: "Solid paint".into(), local_bounds: bounds, ..Object::helper(id, mesh, material) });
        world.solids.owners.insert(helper, id);
        helpers.push(helper);
    }
    if let Some(placed) = world.solids.placed.get_mut(&id) {
        placed.helpers = helpers;
        placed.paints = paints;
    }
}

/// Repairs what a script, a snapshot or an edit of the object changed around the form.
fn follow(world: &mut World, id: ObjectId) {
    let Some(placed) = world.solids.placed.get(&id) else { return };
    let mesh = world.solids.form(id).map(|f| f.parts[0].1);
    let Some(o) = world.scene.get(id) else { return };
    if o.mesh != mesh || !o.lod.is_empty() {
        let form = placed.form;
        show(world, id, form);
    }
    let placed = &world.solids.placed[&id];
    let Some(o) = world.scene.get(id) else { return };
    let paints = o.solid.as_ref().map(|s| s.paints.as_slice()).unwrap_or_default();
    let missing = placed.helpers.iter().any(|h| !world.scene.contains(*h));
    if !placed.helpers.is_empty() && (placed.paints != paints || missing) {
        let old = placed.helpers.clone();
        drop_helpers(world, old);
        paint(world, id);
    }
}

fn material(world: &mut World, p: &SolidPaint) -> Material {
    let mut texture = |path: &str| {
        if path.is_empty() {
            return None;
        }
        world.assets.load_texture(path).map_err(|e| log::error!("solid: {e}")).ok()
    };
    let (texture, normal_map) = (texture(&p.texture), texture(&p.normal_map));
    Material {
        color: p.color,
        texture,
        normal_map,
        tiling: Vec2::ONE,
        pbr: true,
        metallic: p.metallic,
        roughness: p.roughness,
        emissive: p.emissive,
        ..Material::default()
    }
}

/// What the ground is made of where a solid was hit.
pub fn surface_at(world: &World, id: ObjectId, point: Vec3) -> Option<&str> {
    let paints = &world.scene.get(id)?.solid.as_ref()?.paints;
    if paints.iter().all(|p| p.surface.is_empty()) {
        return None;
    }
    let m = world.scene.world_matrix(id);
    if m.determinant() == 0.0 {
        return None;
    }
    let paint = world.solids.body(id)?.paint_at(m.inverse().transform_point3(point))?;
    paints.get((paint as usize).checked_sub(1)?).map(|p| p.surface.as_str())
}

/// Turns a solid with everything that joins and cuts it into one plain shape. The children are to be deleted by the caller.
pub fn bake(world: &World, id: ObjectId) -> Result<SolidShape, String> {
    let r = recipe(&world.scene, id, 0).ok_or("the object is not a solid")?;
    let mut polygons = r.polygons()?;
    csg::seal(&mut polygons);
    let own = r.shape.0.clone();
    let mut out = SolidShape::default();
    for p in polygons {
        let first = out.points.len() as u32;
        out.points.extend(p.corners.iter().map(|c| c.at.as_vec3()));
        let like = p.face.and_then(|f| own.faces.get(f as usize));
        let corners = (first..first + p.corners.len() as u32).collect();
        out.faces.push(match like {
            Some(face) => Face { corners, ..face.clone() },
            None => Face { paint: p.paint, ..Face::new(corners) },
        });
    }
    out.tidy();
    out.check()?;
    Ok(out)
}

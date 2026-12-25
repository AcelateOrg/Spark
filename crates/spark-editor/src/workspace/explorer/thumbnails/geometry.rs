//! Orthographic contact sheets of saved geometry, not game screenshots. The editor's
//! normal engine preview remains the place for shaders, textures, animation and effects.
use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::{Color32, ColorImage, Details, HEIGHT, MIB, Picture, WIDTH, read_local};
use engine::solid::Solid;
use engine::{Assets, Color, Mat4, MeshData, MeshSource, Quat, SceneFile, Transform, Vec2, Vec3};
use spark_reflect::{Reflect, Value};

const MAX_TRIANGLES: usize = 120_000;
const MAX_NODES: usize = 2_048;
/// Strands of one object and pieces of a strand: enough for the form of a coat.
const STRANDS: u32 = 4_000;
const STRAND_PIECES: u32 = 6;
const COATS: usize = 16;

fn document(root: &Path, path: &Path) -> Option<SceneFile> {
    let source = read_local(root, path, 2 * MIB)?;
    let file = spark_scene::parse(std::str::from_utf8(&source).ok()?).ok()?.file;
    (file.nodes.len() <= MAX_NODES).then_some(file)
}

/// Count nested instances *before* asking Spark to expand them. A tiny file can
/// reference the same prefab thousands of times. Never resolve external references.
fn expand(root: &Path, file: &SceneFile) -> Option<SceneFile> {
    let refs = |f: &SceneFile| f.nodes.iter().filter_map(|n| n.prefab.clone()).collect::<Vec<_>>();
    let mut pending = refs(file);
    let mut sources = HashMap::new();
    let mut budget = MAX_NODES.checked_sub(file.nodes.len())?;
    for _ in 0..128 {
        let Some(name) = pending.pop() else {
            let mut fetch = |key: &str| sources.remove(key).ok_or_else(|| format!("unknown prefab {key}"));
            return spark_scene::expand(file, &mut fetch, &|_| false).ok();
        };
        if !sources.contains_key(&name) {
            if sources.len() >= 24 || !Path::new(&name).extension()?.eq_ignore_ascii_case("prefab") {
                return None;
            }
            sources.insert(name.clone(), document(root, &root.join(&name))?);
        }
        let source = sources.get(&name)?;
        budget = budget.checked_sub(source.nodes.len())?;
        pending.extend(refs(source));
    }
    None
}

pub(super) fn scene(root: &Path, path: &Path) -> Option<Picture> {
    let mut file = document(root, path)?;
    let mut drawing = Drawing::default();
    if file.nodes.iter().any(|n| n.prefab.is_some()) {
        if let Some(expanded) = expand(root, &file) {
            file = expanded;
        } else {
            drawing.partial = true;
        }
    }
    let mut models = Models::new(root);
    let mut parents = HashMap::new();
    let mut solids = Solids::default();
    let mut coats = Coats::new(root, &file);
    // SceneFile is in document order (parent before child). Omit invisible subtrees
    // and never instantiate physics, scripts, materials or the game just to browse.
    for node in &file.nodes {
        if !node.visible {
            continue;
        }
        let parent = match &node.parent {
            None => Mat4::IDENTITY,
            Some(id) => match parents.get(id) {
                Some(&matrix) => matrix,
                None => continue,
            },
        };
        let local = node.component("transform").and_then(|v| Transform::from_value(v).ok()).unwrap_or_default();
        let world = parent * Mat4::from_scale_rotation_translation(local.scale, local.rotation, local.position);
        parents.insert(node.id.clone(), world);
        let color = match node.component("material").and_then(|m| m.field("color")) {
            Some(Value::Color([r, g, b, a])) => Color::rgba(*r, *g, *b, *a),
            _ => Color::WHITE,
        };
        if let Some(solid) = node.component("solid").and_then(|v| Solid::from_value(v).ok()) {
            solids.add(node.id.clone(), node.parent.as_ref(), solid, world, color);
            coats.add(node, world, None);
            continue;
        }
        let Some(value) = node.component("mesh") else {
            drawing.partial |= node.component("terrain").is_some();
            coats.add(node, world, None);
            continue;
        };
        let (mut recipe, _) = engine::doc::mesh_from_value(value).ok()?;
        // Surface grids and high segment counts don't change the silhouette at this resolution.
        match &mut recipe {
            MeshSource::Plane { surface, .. } | MeshSource::Box { surface, .. } | MeshSource::Quad { surface, .. } => *surface = false,
            MeshSource::Cylinder { segments, .. } | MeshSource::Sphere { segments, .. } => *segments = (*segments).min(20),
            _ => {}
        }
        if let Some(mesh) = recipe.build_primitive() {
            drawing.add(&mesh, world, color);
            coats.add(node, world, Some(&mesh));
        } else if let MeshSource::Asset { asset, .. } = &recipe
            && models.load(asset).is_some()
            && let Ok(id) = recipe.resolve(&mut models.assets)
            && let Some(mesh) = models.assets.mesh(id)
        {
            drawing.add(mesh, world, color);
            coats.add(node, world, Some(mesh));
        } else {
            drawing.partial = true;
        }
    }
    solids.draw(&mut drawing);
    coats.draw(&mut drawing);
    drawing.finish()
}

/// The solids of a scene in a world of their own: holes and joins need the parents.
#[derive(Default)]
struct Solids {
    world: engine::World,
    objects: HashMap<engine::NodeId, engine::ObjectId>,
}

impl Solids {
    fn add(&mut self, node: engine::NodeId, parent: Option<&engine::NodeId>, solid: Solid, world: Mat4, color: Color) {
        let scene = &mut self.world.scene;
        let parent = parent.and_then(|p| self.objects.get(p)).copied();
        let local = parent.map_or(world, |p| scene.world_matrix(p).inverse() * world);
        let (scale, rotation, position) = local.to_scale_rotation_translation();
        let mut object = engine::Object::empty();
        object.transform = Transform { position, rotation, scale };
        object.material.color = color;
        object.solid = Some(solid);
        let id = scene.add(object);
        // The parent was added a moment ago and cannot be below its child.
        let _ = scene.set_parent(id, parent);
        self.objects.insert(node, id);
    }

    fn draw(mut self, drawing: &mut Drawing) {
        if self.objects.is_empty() {
            return;
        }
        engine::solid::sync(&mut self.world);
        let scene = &self.world.scene;
        for (id, object) in scene.iter() {
            if let Some(mesh) = object.mesh.and_then(|m| self.world.assets.mesh(m)) {
                drawing.add(mesh, scene.world_matrix(id), object.material.color);
            }
        }
    }
}

/// Hair and fur of a scene, grown thin in a world of its own.
struct Coats {
    world: engine::World,
    objects: HashMap<engine::NodeId, engine::ObjectId>,
    /// No node of the scene has hair: nothing is copied.
    none: bool,
    left: usize,
    partial: bool,
}

impl Coats {
    fn new(root: &Path, file: &SceneFile) -> Self {
        let mut world = engine::World::default();
        world.assets.root = root.to_owned();
        let none = !file.nodes.iter().any(|n| n.visible && n.component("hair").is_some());
        Self { world, objects: HashMap::new(), none, left: COATS, partial: false }
    }

    fn add(&mut self, node: &engine::FileNode, world: Mat4, mesh: Option<&MeshData>) {
        if self.none || !world.is_finite() {
            return;
        }
        let parent = node.parent.as_ref().and_then(|p| self.objects.get(p)).copied();
        let local = parent.map_or(world, |p| self.world.scene.world_matrix(p).inverse() * world);
        let (scale, rotation, position) = local.to_scale_rotation_translation();
        let mut object = engine::Object::empty();
        object.transform = Transform { position, rotation, scale };
        object.mesh = mesh.map(|m| self.world.assets.add_mesh(m.clone()));
        if let Some(mut hair) = node.component("hair").and_then(|v| engine::hair::HairComponent::from_value(v).ok()) {
            if self.left == 0 {
                self.partial = true;
            } else {
                self.left -= 1;
                self.thin(&mut hair);
                object.hair = Some(Box::new(hair));
            }
        }
        let id = self.world.scene.add(object);
        let _ = self.world.scene.set_parent(id, parent);
        self.objects.insert(node.id.clone(), id);
    }

    /// The same coat of few wide strands. Only small local files are read for it.
    fn thin(&mut self, hair: &mut engine::hair::HairComponent) {
        let full = if hair.density > 0.0 { engine::hair::MAX_STRANDS } else { hair.count };
        let wide = full as f32 / STRANDS as f32;
        hair.width = (hair.width * wide.max(1.0)).min(hair.length * 0.2).max(hair.width);
        (hair.count, hair.density) = (full.min(STRANDS), 0.0);
        hair.guides = hair.guides.min(64);
        hair.segments = hair.segments.min(STRAND_PIECES);
        let root = self.world.assets.root.clone();
        for map in [&mut hair.density_map, &mut hair.length_map, &mut hair.direction_map, &mut hair.color_map] {
            if !map.is_empty() && read_local(&root, &root.join(&map), 4 * MIB).is_none() {
                map.clear();
                self.partial = true;
            }
        }
        // A picture must not start Blender.
        let path = root.join(&hair.curves);
        if !hair.curves.is_empty() && (engine::blend::is_blend(&path) || read_local(&root, &path, 12 * MIB).is_none()) {
            hair.curves.clear();
            self.partial = true;
        }
    }

    fn draw(mut self, drawing: &mut Drawing) {
        if self.none {
            return;
        }
        self.world.prepare_view();
        for (id, coat) in self.world.hairs.iter() {
            drawing.hair(&engine::hair::lines(&self.world, id, STRANDS as usize), &coat.spec);
        }
        drawing.partial |= self.partial;
    }
}

struct Models {
    assets: Assets,
    loaded: HashMap<String, Option<engine::ModelId>>,
}

impl Models {
    fn new(root: &Path) -> Self {
        let mut assets = Assets::new();
        assets.root = root.to_owned();
        Self { assets, loaded: HashMap::new() }
    }

    fn load(&mut self, key: &str) -> Option<engine::ModelId> {
        if let Some(&cached) = self.loaded.get(key) {
            return cached;
        }
        if self.loaded.len() >= 4 || !engine::model_import::supported(Path::new(key)) || key.contains(':') {
            return None;
        }
        let id = self.prepare(key);
        self.loaded.insert(key.to_owned(), id);
        id
    }

    fn prepare(&mut self, key: &str) -> Option<engine::ModelId> {
        let path = self.assets.root.join(key);
        let mut bytes = read_local(&self.assets.root, &path, 12 * MIB)?;
        let stamp = engine::vfs::modified(&path);
        // Browsing a folder must not start Blender: a picture needs a model that was loaded once.
        if engine::blend::is_blend(&path) {
            bytes = engine::blend::cached(&path, &bytes)?;
        }
        let bytes = model_source(&bytes)?;
        let model = engine::assets::PreparedModelWithStreams::from_bytes(path, stamp, &bytes).ok()?;
        self.assets.insert_prepared_model_with_streams(key, model).ok()
    }
}

/// Keep Spark's own glTF loader for geometry and node transforms. Strip texture,
/// animation and morph work first: simply browsing a folder must not decompress a
/// model's textures or follow a URI. The original source is never rewritten.
fn model_source(bytes: &[u8]) -> Option<Vec<u8>> {
    use serde_json::{Value as Json, json};
    let (json_bytes, tail) = if bytes.starts_with(b"glTF") {
        let end = 20usize.checked_add(u32::from_le_bytes(bytes.get(12..16)?.try_into().ok()?) as usize)?;
        (bytes.get(20..end)?, bytes.get(end..)?)
    } else {
        (bytes, &[][..])
    };
    if json_bytes.len() > 2 * MIB || !spark_project::assets::standalone_model_source(bytes) {
        return None;
    }
    let mut doc: Json = serde_json::from_slice(json_bytes).ok()?;
    let object = doc.as_object_mut()?;
    for k in ["animations", "images", "textures", "samplers", "skins", "extensionsRequired", "extensionsUsed", "extensions"] {
        object.remove(k);
    }
    if doc.get("buffers")?.as_array()?.len() != 1 || doc.get("nodes")?.as_array()?.len() > MAX_NODES {
        return None;
    }
    for node in doc.get_mut("nodes")?.as_array_mut()? {
        node.as_object_mut()?.remove("skin");
        node.as_object_mut()?.remove("weights");
    }
    if let Some(materials) = doc.get_mut("materials") {
        for material in materials.as_array_mut()? {
            *material = match material.pointer("/pbrMetallicRoughness/baseColorFactor") {
                Some(color) => json!({"pbrMetallicRoughness":{"baseColorFactor":color}}),
                None => json!({}),
            };
        }
    }
    let accessors = doc.get("accessors")?.as_array()?.iter().map(|a| a.get("count")?.as_u64()).collect::<Option<Vec<_>>>()?;
    let mut remaining = 6 * MAX_TRIANGLES as u64;
    for mesh in doc.get_mut("meshes")?.as_array_mut()? {
        mesh.as_object_mut()?.remove("weights");
        for p in mesh.get_mut("primitives")?.as_array_mut()? {
            p.as_object_mut()?.remove("targets");
            p.get_mut("attributes")?.as_object_mut()?.retain(|k, _| k == "POSITION");
            for index in [p.pointer("/attributes/POSITION")?, p.get("indices").unwrap_or(&Json::Null)] {
                if let Some(i) = index.as_u64() {
                    remaining = remaining.checked_sub(*accessors.get(usize::try_from(i).ok()?)?)?;
                }
            }
        }
    }
    let mut json = serde_json::to_vec(&doc).ok()?;
    if tail.is_empty() {
        return Some(json);
    }
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut result = bytes.get(..20)?.to_vec();
    result[8..12].copy_from_slice(&((20 + json.len() + tail.len()) as u32).to_le_bytes());
    result[12..16].copy_from_slice(&(json.len() as u32).to_le_bytes());
    result.extend_from_slice(&json);
    result.extend_from_slice(tail);
    Some(result)
}

pub(super) fn model(root: &Path, path: &Path) -> Option<Picture> {
    let mut models = Models::new(root);
    let id = models.load(path.strip_prefix(root).ok()?.to_str()?)?;
    let model = models.assets.model(id)?;
    let mut drawing = Drawing::default();
    let mut visited = HashSet::new();
    let mut pending = model.roots.clone();
    while let Some(i) = pending.pop() {
        if !visited.insert(i) {
            continue;
        }
        let node = model.nodes.get(i)?;
        pending.extend(&node.children);
        if let Some(mesh) = node.mesh {
            let matrix = model.node_matrix(i);
            for primitive in model.meshes.get(mesh)? {
                drawing.add(models.assets.mesh(primitive.mesh)?, matrix, primitive.material.color);
            }
        }
    }
    drawing.finish()
}

#[derive(Default)]
struct Drawing {
    triangles: Vec<([Vec3; 3], Color32)>,
    colors: Vec<Color32>,
    meshes: usize,
    partial: bool,
}

impl Drawing {
    fn add(&mut self, mesh: &MeshData, world: Mat4, color: Color) {
        if self.triangles.len() + mesh.indices.len() / 3 > MAX_TRIANGLES || !world.is_finite() {
            self.partial = true;
            return;
        }
        let [r, g, b, _] = color.to_rgba8();
        let base = Color32::from_rgb(r, g, b);
        if self.colors.len() < 6 && !self.colors.contains(&base) {
            self.colors.push(base);
        }
        self.meshes += 1;
        let tilt = Quat::from_rotation_x(0.53) * Quat::from_rotation_y(-0.62);
        let view = Mat4::from_quat(tilt) * world;
        for &face in mesh.indices.as_chunks::<3>().0 {
            let points = face.map(|i| view.transform_point3(Vec3::from_array(mesh.vertices[i as usize].position)));
            let [a, middle, c] = points;
            let Some(normal) = (middle - a).cross(c - a).try_normalize() else { continue };
            let n = if normal.z < 0. { -normal } else { normal };
            let light = 0.68 + 0.39 * n.dot(Vec3::new(-0.46, 0.78, 0.42));
            let [r, g, b] = [r, g, b].map(|v| (v as f32 * light) as u8);
            self.triangles.push((points, Color32::from_rgb(r, g, b)));
        }
    }

    /// Strands as strips that face the viewer.
    fn hair(&mut self, lines: &[(Vec<Vec3>, [f32; 3])], spec: &engine::hair::HairComponent) {
        let tilt = Quat::from_rotation_x(0.53) * Quat::from_rotation_y(-0.62);
        let (root, tip) = (spec.color.to_linear(), spec.tip_color.to_linear());
        for (line, tint) in lines {
            let line: Vec<Vec3> = line.iter().map(|&p| tilt * p).collect();
            let last = (line.len() - 1).max(1) as f32;
            for (k, w) in line.windows(2).enumerate() {
                if self.triangles.len() + 2 > MAX_TRIANGLES {
                    self.partial = true;
                    return;
                }
                let way = w[1] - w[0];
                let side = Vec3::new(-way.y, way.x, 0.0).normalize_or_zero();
                let half = |f: f32| side * (spec.width * 0.5 * (1.0 + (spec.tip_width - 1.0) * f * f));
                let (a, b) = (half(k as f32 / last), half((k + 1) as f32 / last));
                // A strand is brightest across the light.
                let light = 0.55 + 0.5 * way.normalize_or_zero().cross(Vec3::new(-0.46, 0.78, 0.42)).length();
                let at = (k as f32 + 0.5) / last;
                let [red, green, blue] = std::array::from_fn(|i| {
                    (engine::color::linear_to_srgb(root[i] + (tip[i] - root[i]) * at) * tint[i] * light * 255.0) as u8
                });
                let color = Color32::from_rgb(red, green, blue);
                self.triangles.push(([w[0] - a, w[0] + a, w[1] + b], color));
                self.triangles.push(([w[0] - a, w[1] + b, w[1] - b], color));
            }
        }
    }

    fn finish(mut self) -> Option<Picture> {
        let first = self.triangles.first()?.0[0].truncate();
        let (mut min, mut max) = (first, first);
        for (face, _) in &self.triangles {
            for p in face {
                min = min.min(p.truncate());
                max = max.max(p.truncate());
            }
        }
        let size = Vec2::new(WIDTH as f32, HEIGHT as f32);
        let scale = ((size - Vec2::splat(8.)) / (max - min)).min_element();
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let map = |p: Vec3| (size * 0.5 + (p.truncate() - (min + max) * 0.5) * Vec2::new(scale, -scale)).extend(p.z);
        let mut image = ColorImage::filled([WIDTH, HEIGHT], Color32::TRANSPARENT);
        let mut depth = vec![f32::NEG_INFINITY; WIDTH * HEIGHT];
        let mut budget = 3_000_000;
        for (face, color) in self.triangles {
            if !raster(&mut image, &mut depth, face.map(map), color, &mut budget) {
                self.partial = true;
                break;
            }
        }
        if !depth.iter().any(|d| d.is_finite()) {
            return None;
        }
        Some(Picture { image, details: Details::Geometry { meshes: self.meshes, colors: self.colors, partial: self.partial } })
    }
}

/// A tiny depth buffer makes overlapping meshes independent of file order.
/// Cap work even for thousands of coincident, screen-sized triangles.
fn raster(image: &mut ColorImage, depth: &mut [f32], [a, b, c]: [Vec3; 3], color: Color32, budget: &mut usize) -> bool {
    let min = a.min(b).min(c);
    let max = a.max(b).max(c);
    let (u, v) = ((b - a).truncate(), (c - a).truncate());
    let area = u.perp_dot(v);
    if area.abs() < 1e-5 {
        return true;
    }
    for y in min.y as usize..(max.y.ceil() as usize).min(HEIGHT) {
        for x in min.x as usize..(max.x.ceil() as usize).min(WIDTH) {
            if *budget == 0 {
                return false;
            }
            *budget -= 1;
            let offset = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - a.truncate();
            let s = offset.perp_dot(v) / area;
            let t = u.perp_dot(offset) / area;
            if s >= 0. && t >= 0. && s + t <= 1. {
                let z = a.z + s * (b.z - a.z) + t * (c.z - a.z);
                let i = y * WIDTH + x;
                if z > depth[i] {
                    image.pixels[i] = color;
                    depth[i] = z;
                }
            }
        }
    }
    true
}

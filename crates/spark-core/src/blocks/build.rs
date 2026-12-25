//! Turns the cells of a level into drawn copies and colliders.

use crate::clock::SystemTime;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use super::grid::{self, Block, BlockGrid, Cell, Chunk, Key, SIDE};
use super::palette::{self, Collision, Loaded, Origin, Palette, Piece, PieceShape};
use super::{BlockWorld, Blocks, shapes, turns};
use crate::instances::{Instance, InstanceOptions, PackedInstance};
use crate::physics::Body;
use crate::scene::{Object, ObjectId, Scene};
use crate::{Aabb, Color, Mat4, Material, MeshData, MeshId, Quat, Vec3, World};

/// Shape of the pieces of one chunk that are made of the same thing, in the space of the level's object.
#[derive(Clone, Debug, Default)]
pub struct BlockShape {
    /// Middle and full size.
    pub boxes: Vec<(Vec3, Vec3)>,
    /// Points of a convex body, where it is and how it is turned.
    pub hulls: Vec<(Arc<Vec<Vec3>>, Vec3, Quat)>,
    /// A triangle mesh. A shape has either this or the bodies above.
    pub points: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
}

/// One mesh of a piece, around the middle of its cell.
#[derive(Clone, Debug)]
pub struct Part {
    pub mesh: MeshData,
    pub lod: Vec<(f32, MeshData)>,
    pub material: Material,
}

/// A loaded piece of one level.
struct Model {
    patterns: Vec<ObjectId>,
    meshes: Vec<MeshId>,
    triangles: Vec<[Vec3; 3]>,
    bounds: Aabb,
    hull: Arc<Vec<Vec3>>,
    collision: Collision,
    surface: String,
    nav: bool,
    full: bool,
}

#[derive(Clone, PartialEq)]
struct Look {
    palette: String,
    cell: Vec3,
    layer: String,
}

struct BuiltChunk {
    source: Arc<Chunk>,
    bodies: Vec<ObjectId>,
}

/// What one level made.
pub(crate) struct Built {
    look: Look,
    drawn: (bool, f32),
    palette: Option<Arc<Palette>>,
    stamp: u64,
    names: Vec<String>,
    models: Vec<Option<Model>>,
    chunks: BTreeMap<Key, BuiltChunk>,
    /// How many cells the largest piece sticks out of its own.
    reach: Cell,
    /// Prefabs the pieces were made of.
    files: Vec<(PathBuf, Option<SystemTime>)>,
    pub(crate) problems: Vec<String>,
}

impl Built {
    pub(crate) fn counts(&self) -> (usize, usize, usize) {
        let bodies = self.chunks.values().map(|c| c.bodies.len()).sum();
        (bodies, self.models.iter().flatten().map(|m| m.patterns.len()).sum(), self.chunks.len())
    }

    fn model(&self, block: Block) -> Option<&Model> {
        self.models.get(usize::from(block.piece))?.as_ref()
    }
}

/// Where a ray met a piece.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockHit {
    pub cell: Cell,
    pub block: Block,
    /// Side of the cell the ray came from: the neighbour there is where a new piece goes.
    pub face: Cell,
    /// Place and direction of the surface in the world.
    pub point: Vec3,
    pub normal: Vec3,
    pub distance: f32,
}

fn options(shadows: bool, distance: f32) -> InstanceOptions {
    let distance = if distance.is_finite() { distance.clamp(1.0, 1e5) } else { 1000.0 };
    InstanceOptions { distance, shadow_distance: if shadows { distance } else { 0.0 }, ..Default::default() }
}

/// Builds what changed since the last call. Costs one comparison when nothing did.
pub fn sync(world: &mut World) {
    if world.blocks.seen == Some(world.scene.revision()) {
        return;
    }
    let owners: BTreeSet<ObjectId> = world.scene.runtime_objects().filter(|(_, o)| o.blocks.is_some()).map(|(id, _)| id).collect();
    if owners.is_empty() && world.blocks.built.is_empty() {
        world.blocks.seen = Some(world.scene.revision());
        return;
    }
    let mut built = std::mem::take(&mut world.blocks.built);
    let gone: Vec<ObjectId> = built.keys().copied().filter(|id| !owners.contains(id)).collect();
    for level in gone.iter().filter_map(|id| built.remove(id)) {
        drop_level(world, level);
    }
    for owner in owners {
        let Some(blocks) = world.scene.get(owner).and_then(|o| o.blocks.as_ref()) else { continue };
        let old = built.remove(&owner);
        let level = match old {
            Some(level)
                if level.stamp == blocks.cells.stamp() && level.drawn == (blocks.shadows, blocks.distance) && same(&level, blocks) =>
            {
                level
            }
            old => {
                let blocks = blocks.clone();
                update(world, owner, &blocks, old)
            }
        };
        built.insert(owner, level);
    }
    world.blocks.built = built;
    world.blocks.seen = Some(world.scene.revision());
}

fn same(level: &Built, blocks: &Blocks) -> bool {
    level.look.palette == blocks.palette && level.look.cell == blocks.size() && level.look.layer == blocks.layer
}

/// The palette of a file, read once.
pub fn palette_of(world: &mut World, path: &str) -> Result<Arc<Palette>, String> {
    if path.is_empty() {
        return Err("no palette is chosen".into());
    }
    if let Some(loaded) = world.blocks.palettes.get(path) {
        return loaded.palette.clone();
    }
    let root = world.assets.root.clone();
    let palette = Palette::load(&root, path).map(Arc::new);
    let modified = crate::vfs::jail(&root, path).ok().and_then(|p| crate::vfs::modified(&p));
    world.blocks.palettes.insert(path.into(), Loaded { palette: palette.clone(), modified });
    palette
}

/// Reads palettes and prefabs of pieces again when their files changed. Returns what was read.
pub fn reload(world: &mut World) -> Vec<String> {
    let root = world.assets.root.clone();
    let mut read = Vec::new();
    let mut palettes = std::mem::take(&mut world.blocks.palettes);
    for (path, loaded) in &mut palettes {
        let modified = crate::vfs::jail(&root, path).ok().and_then(|p| crate::vfs::modified(&p));
        if modified == loaded.modified {
            continue;
        }
        loaded.modified = modified;
        match Palette::load(&root, path) {
            Ok(p) => loaded.palette = Ok(Arc::new(p)),
            // The level keeps the pieces it has until the file is right again.
            Err(e) => {
                log::error!("blocks: {e}");
                if loaded.palette.is_ok() {
                    continue;
                }
                loaded.palette = Err(e);
            }
        }
        read.push(path.clone());
    }
    world.blocks.palettes = palettes;
    let old: Vec<ObjectId> = world
        .blocks
        .built
        .iter()
        .filter(|(_, b)| {
            let current = world.blocks.palettes.get(&b.look.palette).and_then(|l| l.palette.as_ref().ok());
            let other = match (&b.palette, current) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
                (a, b) => a.is_some() != b.is_some(),
            };
            other || b.files.iter().any(|(f, m)| crate::vfs::modified(f) != *m)
        })
        .map(|(id, _)| *id)
        .collect();
    for id in &old {
        if let Some(level) = world.blocks.built.remove(id) {
            for (f, m) in &level.files {
                if crate::vfs::modified(f) != *m {
                    read.push(f.strip_prefix(&root).unwrap_or(f).to_string_lossy().replace('\\', "/"));
                }
            }
            drop_level(world, level);
        }
    }
    if !old.is_empty() {
        world.blocks.seen = None;
    }
    read
}

fn drop_level(world: &mut World, level: Built) {
    for chunk in level.chunks.into_values() {
        drop_bodies(world, chunk.bodies);
    }
    for model in level.models.into_iter().flatten() {
        drop_model(world, model);
    }
}

fn drop_bodies(world: &mut World, bodies: Vec<ObjectId>) {
    for id in bodies {
        world.blocks.bodies.remove(&id);
        if world.scene.contains(id) {
            world.destroy_object(id);
        }
    }
}

fn drop_model(world: &mut World, model: Model) {
    for id in model.patterns {
        if world.scene.contains(id) {
            world.destroy_object(id);
        }
    }
    for mesh in model.meshes {
        world.assets.free_mesh(mesh);
    }
}

fn update(world: &mut World, owner: ObjectId, blocks: &Blocks, old: Option<Built>) -> Built {
    let grid = &blocks.cells;
    let kept = |a: &[String], b: &[String]| a.iter().zip(b).all(|(a, b)| a == b);
    let mut level = match old {
        Some(level) if same(&level, blocks) && kept(&level.names, grid.names()) => level,
        old => {
            if let Some(level) = old {
                drop_level(world, level);
            }
            let (palette, problems) = match palette_of(world, &blocks.palette) {
                Ok(p) => (Some(p), Vec::new()),
                Err(e) if grid.is_empty() && blocks.palette.is_empty() => (None, vec![e]),
                Err(e) => {
                    log::error!("blocks on '{}': {e}", world.scene[owner].name);
                    (None, vec![e])
                }
            };
            Built {
                look: Look { palette: blocks.palette.clone(), cell: blocks.size(), layer: blocks.layer.clone() },
                drawn: (blocks.shadows, blocks.distance),
                palette,
                stamp: 0,
                names: Vec::new(),
                models: Vec::new(),
                chunks: BTreeMap::new(),
                reach: Cell::ZERO,
                files: Vec::new(),
                problems,
            }
        }
    };
    if level.drawn != (blocks.shadows, blocks.distance) {
        level.drawn = (blocks.shadows, blocks.distance);
        for &id in level.models.iter().flatten().flat_map(|m| &m.patterns) {
            world.instances.set_options(id, options(blocks.shadows, blocks.distance));
        }
    }
    if level.stamp == grid.stamp() {
        return level;
    }
    level.stamp = grid.stamp();
    if grid.names().len() > level.names.len() {
        level.names = grid.names().to_vec();
        level.models.resize_with(level.names.len(), || None);
    }

    let gone: Vec<Key> = level.chunks.keys().filter(|k| !grid.chunks().contains_key(*k)).copied().collect();
    let changed: Vec<(Key, Arc<Chunk>)> = grid
        .chunks()
        .iter()
        .filter(|(k, c)| level.chunks.get(*k).is_none_or(|b| !Arc::ptr_eq(&b.source, c) && b.source != **c))
        .map(|(k, c)| (*k, c.clone()))
        .collect();
    let used: BTreeSet<u16> = changed.iter().flat_map(|(_, c)| c.iter().map(|(_, b)| b.piece)).collect();
    for piece in used {
        if level.models[usize::from(piece)].is_none() {
            let model = load_model(world, owner, &mut level, grid.name(piece), blocks);
            level.models[usize::from(piece)] = Some(model);
        }
    }

    // A piece that is covered on all sides is not drawn, so a change at the side of a chunk also concerns the next one.
    let mut draw: BTreeSet<Key> = changed.iter().map(|(k, _)| *k).chain(gone.iter().copied()).collect();
    let empty = Arc::new(Vec::new());
    for key in changed.iter().map(|(k, _)| k).chain(&gone) {
        let covers =
            |chunk: Option<&Arc<Chunk>>, at: Cell| chunk.and_then(|c| c.at(at)).and_then(|b| level.model(b)).is_some_and(|m| m.full);
        let (old, new) = (level.chunks.get(key).map(|c| &c.source), grid.chunks().get(key));
        for side in turns::TOPS {
            let next = grid::key(grid::unkey(*key) + side);
            if !draw.contains(&next) && grid.chunks().contains_key(&next) && face_cells(side).any(|c| covers(old, c) != covers(new, c)) {
                draw.insert(next);
            }
        }
    }
    let draw: Vec<Key> = draw.into_iter().collect();
    let drawn = crate::tasks::map(&draw, 1, |key| copies(grid, &level, blocks, *key));
    for (key, copies) in draw.iter().zip(drawn) {
        let at = grid::unkey(*key);
        // The set only wants a key of two numbers; chunks reach 31250 at most.
        let cell = (at.x, at.y << 16 | (at.z & 0xffff));
        for (piece, model) in level.models.iter().enumerate() {
            let Some(model) = model else { continue };
            let items = copies.get(&(piece as u16)).unwrap_or(&empty);
            for &pattern in &model.patterns {
                world.instances.set_cell(pattern, cell, items.clone());
            }
        }
    }

    let shapes = crate::tasks::map(&changed, 1, |(key, chunk)| shapes_of(grid, &level, blocks.size(), *key, chunk));
    let mut touched = Aabb::EMPTY;
    let size = blocks.size() * SIDE as f32;
    let overlap = level.reach.as_vec3() * blocks.size();
    let mut touch = |key: &Key| {
        let min = grid::unkey(*key).as_vec3() * size;
        touched = touched.union(&Aabb::new(min - overlap, min + size + overlap));
    };
    for key in &gone {
        touch(key);
        if let Some(chunk) = level.chunks.remove(key) {
            drop_bodies(world, chunk.bodies);
        }
    }
    for ((key, source), shapes) in changed.into_iter().zip(shapes) {
        touch(&key);
        if let Some(old) = level.chunks.remove(&key) {
            drop_bodies(world, old.bodies);
        }
        let mut bodies = Vec::new();
        for (surface, shape) in shapes {
            let body = Object {
                name: "Blocks collider".into(),
                transient: true,
                visible: false,
                parent: Some(owner),
                body: Some(Body { surface, layer: blocks.layer.clone(), ..Body::fixed() }),
                ..Object::empty()
            };
            let id = world.scene.add(body);
            world.blocks.bodies.insert(id, (owner, Arc::new(shape)));
            bodies.push(id);
        }
        level.chunks.insert(key, BuiltChunk { source, bodies });
    }
    if !touched.is_empty() {
        let b = touched.transform(&world.scene.world_matrix(owner));
        crate::nav::refresh(world, b.min, b.max);
    }
    level
}

/// Cells of a chunk at one of its sides.
fn face_cells(side: Cell) -> impl Iterator<Item = Cell> {
    let axis = if side.x != 0 {
        0
    } else if side.y != 0 {
        1
    } else {
        2
    };
    let fixed = if side[axis] > 0 { SIDE - 1 } else { 0 };
    (0..SIDE * SIDE).map(move |i| {
        let mut c = Cell::ZERO;
        c[axis] = fixed;
        c[(axis + 1) % 3] = i % SIDE;
        c[(axis + 2) % 3] = i / SIDE;
        c
    })
}

/// Whether all six neighbours of a cell hide it.
fn covered(grid: &BlockGrid, level: &Built, chunk: &Chunk, origin: Cell, at: Cell) -> bool {
    turns::TOPS.iter().all(|side| {
        let next = at + *side;
        let inside = next.cmpge(Cell::ZERO).all() && next.cmplt(Cell::splat(SIDE)).all();
        let block = if inside { chunk.at(next) } else { grid.get(origin + next) };
        block.and_then(|b| level.model(b)).is_some_and(|m| m.full)
    })
}

/// Where the pieces of a chunk are drawn.
fn copies(grid: &BlockGrid, level: &Built, blocks: &Blocks, key: Key) -> BTreeMap<u16, Arc<Vec<PackedInstance>>> {
    let Some(chunk) = grid.chunks().get(&key) else { return BTreeMap::new() };
    let origin = grid::unkey(key) * SIDE;
    let mut out: BTreeMap<u16, Vec<PackedInstance>> = BTreeMap::new();
    for (at, block) in chunk.iter() {
        if !covered(grid, level, chunk, origin, at) {
            let copy = Instance { position: blocks.center(origin + at), rotation: turns::rotation(block.turn), ..Default::default() };
            out.entry(block.piece).or_default().push(PackedInstance::new(&copy, 0.0));
        }
    }
    out.into_iter().map(|(piece, items)| (piece, Arc::new(items))).collect()
}

/// The box around a turned piece, around the middle of its cell.
fn turned_bounds(b: &Aabb, turn: u8) -> Aabb {
    let (a, b) = (turns::apply_point(turn, b.min), turns::apply_point(turn, b.max));
    Aabb::new(a.min(b), a.max(b))
}

/// Colliders of a chunk by surface: boxes of equal pieces grow together, so a floor is one box.
fn shapes_of(grid: &BlockGrid, level: &Built, size: Vec3, key: Key, chunk: &Chunk) -> Vec<(String, BlockShape)> {
    let origin = grid::unkey(key) * SIDE;
    let half = size * 0.5;
    type Joined = (Aabb, Vec<bool>);
    let mut boxes: BTreeMap<(&str, [i32; 6]), Joined> = BTreeMap::new();
    let mut bodies: BTreeMap<&str, BlockShape> = BTreeMap::new();
    let mut meshes: BTreeMap<&str, BlockShape> = BTreeMap::new();
    for (at, block) in chunk.iter() {
        let Some(model) = level.model(block) else { continue };
        let center = ((origin + at).as_vec3() + 0.5) * size;
        match model.collision {
            Collision::None | Collision::Auto => {}
            Collision::Box => {
                let b = turned_bounds(&model.bounds, block.turn);
                let near = |v: f32, side: f32| (v / side * 2048.0).round() as i32;
                let code = std::array::from_fn(|i| near(if i < 3 { b.min[i] } else { b.max[i - 3] }, size[i % 3]));
                let cells = &mut boxes.entry((&model.surface, code)).or_insert_with(|| (b, vec![false; grid::VOLUME])).1;
                cells[((at.y * SIDE + at.z) * SIDE + at.x) as usize] = true;
            }
            _ if covered(grid, level, chunk, origin, at) => {}
            Collision::Hull => {
                bodies.entry(&model.surface).or_default().hulls.push((model.hull.clone(), center, turns::rotation(block.turn)));
            }
            Collision::Mesh => {
                let shape = meshes.entry(&model.surface).or_default();
                for t in &model.triangles {
                    let first = shape.points.len() as u32;
                    shape.points.extend(t.map(|p| center + turns::apply_point(block.turn, p)));
                    shape.triangles.push([first, first + 1, first + 2]);
                }
            }
        }
    }
    for ((surface, _), (b, mut cells)) in boxes {
        // A box that reaches both sides of its cell goes on in the next one.
        let whole = [0, 1, 2].map(|i| (b.min[i] + half[i]).abs() < size[i] * 1e-3 && (b.max[i] - half[i]).abs() < size[i] * 1e-3);
        let out = &mut bodies.entry(surface).or_default().boxes;
        let slot = |c: Cell| ((c.y * SIDE + c.z) * SIDE + c.x) as usize;
        for i in 0..grid::VOLUME {
            if !cells[i] {
                continue;
            }
            let i = i as i32;
            let from = Cell::new(i % SIDE, i / (SIDE * SIDE), i / SIDE % SIDE);
            let mut to = from;
            for axis in [0, 2, 1] {
                while whole[axis] && to[axis] + 1 < SIDE {
                    let (mut a, mut z) = (from, to);
                    a[axis] = to[axis] + 1;
                    z[axis] = a[axis];
                    let mut layer = (a.y..=z.y).flat_map(|y| (a.z..=z.z).flat_map(move |k| (a.x..=z.x).map(move |x| Cell::new(x, y, k))));
                    if !layer.all(|c| cells[slot(c)]) {
                        break;
                    }
                    to[axis] += 1;
                }
            }
            for c in (from.y..=to.y).flat_map(|y| (from.z..=to.z).flat_map(move |z| (from.x..=to.x).map(move |x| Cell::new(x, y, z)))) {
                cells[slot(c)] = false;
            }
            let min = ((origin + from).as_vec3() + 0.5) * size + b.min;
            let max = ((origin + to).as_vec3() + 0.5) * size + b.max;
            out.push(((min + max) * 0.5, max - min));
        }
    }
    bodies.into_iter().chain(meshes).map(|(surface, shape)| (surface.to_string(), shape)).collect()
}

fn load_model(world: &mut World, owner: ObjectId, level: &mut Built, name: &str, blocks: &Blocks) -> Model {
    let size = blocks.size();
    let piece = level.palette.as_ref().and_then(|p| p.get(name)).cloned();
    let made = match &piece {
        Some(piece) => piece_parts(world, piece, size),
        None if level.palette.is_none() => Err(String::new()),
        None => Err(format!("'{}' has no piece '{name}'", blocks.palette)),
    };
    let (parts, piece) = match (made, piece) {
        (Ok(parts), Some(piece)) => (parts, piece),
        (made, _) => {
            // The cells are still there: a loud box says that something is missing.
            if let Err(e) = made
                && !e.is_empty()
            {
                log::error!("blocks on '{}': {name}: {e}", world.scene[owner].name);
                level.problems.push(format!("{name}: {e}"));
            }
            let stand_in = Piece { shape: PieceShape::Box, color: Some(Color::rgb(1.0, 0.0, 1.0)), ..Piece::default() };
            (piece_parts(world, &stand_in, size).unwrap_or_default(), stand_in)
        }
    };
    if !piece.prefab.is_empty()
        && let Ok(file) = crate::vfs::jail(&world.assets.root, &piece.prefab)
    {
        let modified = crate::vfs::modified(&file);
        level.files.push((file, modified));
    }
    let mut triangles = Vec::new();
    for part in &parts {
        let at = |i: u32| part.mesh.vertices.get(i as usize).map_or(Vec3::ZERO, |v| Vec3::from_array(v.position));
        triangles.extend(part.mesh.indices.as_chunks::<3>().0.iter().map(|t| t.map(at)));
    }
    let bounds = Aabb::from_points(triangles.iter().flatten().copied());
    let half = size * 0.5;
    let whole = !bounds.is_empty() && (bounds.min + half).abs().max((bounds.max - half).abs()).cmplt(size * 1e-3).all();
    let clear = |world: &World| {
        parts.iter().any(|p| {
            let m = &p.material;
            let cut = |t: crate::TextureId| world.assets.texture(t).is_some_and(|i| i.pixels.as_chunks::<4>().0.iter().any(|p| p[3] < 255));
            m.color.a < 1.0
                || !matches!(m.blend, spark_types::BlendMode::Auto | spark_types::BlendMode::Opaque)
                || m.shader.is_some()
                || m.texture.is_some_and(cut)
        })
    };
    let full = piece.full.unwrap_or_else(|| piece.shape == PieceShape::Box && whole && !clear(world));
    let mut collision = if triangles.is_empty() { Collision::None } else { piece.collides() };
    let mut hull = Vec::new();
    if collision == Collision::Hull {
        let mut points: Vec<Vec3> = triangles.iter().flatten().copied().collect();
        points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)).then(a.z.total_cmp(&b.z)));
        points.dedup_by(|a, b| a.distance_squared(*b) < 1e-10);
        // A flat piece has no inside.
        if bounds.size().min_element() < 1e-4 {
            collision = Collision::Mesh;
        }
        hull = points;
    }
    if !bounds.is_empty() {
        let out = ((bounds.max - half).max(-half - bounds.min) / size - 1e-3).ceil().max(Vec3::ZERO).max_element();
        level.reach = level.reach.max(Cell::splat(out.min(64.0) as i32));
    }
    let options = options(blocks.shadows, blocks.distance);
    let (mut patterns, mut meshes) = (Vec::new(), Vec::new());
    for part in parts {
        let mesh = world.assets.add_mesh(part.mesh);
        meshes.push(mesh);
        let lod: Vec<(f32, MeshId)> = part.lod.into_iter().map(|(d, m)| (d, world.assets.add_mesh(m))).collect();
        meshes.extend(lod.iter().map(|l| l.1));
        let pattern = Object {
            name: format!("Blocks: {name}"),
            transient: true,
            parent: Some(owner),
            mesh: Some(mesh),
            lod,
            material: part.material,
            ..Object::empty()
        };
        patterns.push(crate::instances::spawn(world, pattern, options, None));
    }
    Model { patterns, meshes, triangles, bounds, hull: Arc::new(hull), collision, surface: piece.surface, nav: piece.nav, full }
}

/// The meshes of a piece around the middle of a cell of this size: for drawing it somewhere else than in a level, like a
/// preview.
pub fn piece_parts(world: &mut World, piece: &Piece, cell: Vec3) -> Result<Vec<Part>, String> {
    let anchor = match piece.origin {
        Origin::Bottom => Vec3::new(0.0, -0.5, 0.0),
        Origin::Center => Vec3::ZERO,
        Origin::Corner => Vec3::splat(-0.5),
    };
    let stand = Mat4::from_translation(anchor * cell + piece.offset) * Mat4::from_rotation_y(piece.angle.to_radians());
    let mut parts = if piece.shape != PieceShape::None {
        let size = piece.size.unwrap_or(cell) * piece.scale;
        let pivot = anchor + 0.5;
        let place = stand * Mat4::from_scale(size) * Mat4::from_translation(-pivot);
        vec![Part { mesh: shapes::mesh(piece.shape).transformed(&place), lod: Vec::new(), material: Material::default() }]
    } else {
        let root = if piece.prefab.is_empty() {
            let model = world.assets.load_model(&piece.model)?;
            let part = Some(piece.part.as_str()).filter(|p| !p.is_empty());
            crate::animation::spawn_model_node(world, model, None, part).ok_or_else(|| {
                let names: Vec<&str> =
                    world.assets.model(model).into_iter().flat_map(|m| &m.nodes).map(|n| n.name.as_str()).take(12).collect();
                format!("'{}' has no part '{}' (it has: {})", piece.model, piece.part, names.join(", "))
            })?
        } else {
            let load = world.blocks.prefabs.ok_or("prefabs cannot be read here")?;
            load(world, &piece.prefab)?
        };
        let parts = collect(world, root, stand * Mat4::from_scale(piece.scale));
        world.destroy_object(root);
        if parts.is_empty() {
            return Err("there is nothing to see in it".into());
        }
        parts
    };
    let texture = |world: &mut World, path: &str| if path.is_empty() { Ok(None) } else { world.assets.load_texture(path).map(Some) };
    let (color, normals) = (texture(world, &piece.texture)?, texture(world, &piece.normal_map)?);
    for m in parts.iter_mut().map(|p| &mut p.material) {
        m.color = piece.color.unwrap_or(m.color);
        m.texture = color.or(m.texture);
        m.normal_map = normals.or(m.normal_map);
        m.emissive = piece.emissive.unwrap_or(m.emissive);
        if let Some(v) = piece.metallic {
            *m = m.with_metallic(v);
        }
        if let Some(v) = piece.roughness {
            *m = m.with_roughness(v);
        }
    }
    Ok(parts)
}

/// The meshes below an object, moved to where they are drawn relative to it and then by `place`.
fn collect(world: &World, root: ObjectId, place: Mat4) -> Vec<Part> {
    let own = world.scene.world_matrix(root).inverse();
    let mut parts = Vec::new();
    let mut queue = vec![root];
    while let Some(id) = queue.pop() {
        let Some(o) = world.scene.get(id).filter(|o| o.visible) else { continue };
        queue.extend(o.child_ids().iter().rev());
        // The place of the root itself is where somebody put it, not part of the piece.
        let m = place * own * world.scene.world_matrix(id);
        let moved = |mesh: MeshId| world.assets.mesh(mesh).filter(|d| !d.indices.is_empty()).map(|d| d.transformed(&m));
        if let Some(mesh) = o.mesh.and_then(moved) {
            let lod = o.lod.iter().filter_map(|&(d, mesh)| Some((d, moved(mesh)?))).collect();
            parts.push(Part { mesh, lod, material: o.material });
        }
    }
    parts
}

/// The first piece on the way of a ray through a level. `max` is in metres; `whole` takes every filled cell for a full box
/// instead of looking at its triangles.
pub fn raycast(world: &World, owner: ObjectId, origin: Vec3, dir: Vec3, max: f32, whole: bool) -> Option<BlockHit> {
    let blocks = world.scene.get(owner)?.blocks.as_ref()?;
    let grid = &blocks.cells;
    let dir = dir.normalize_or_zero();
    let model = world.scene.world_matrix(owner);
    let inverse = model.inverse();
    if dir == Vec3::ZERO || !inverse.is_finite() || !origin.is_finite() || max.is_nan() || grid.is_empty() {
        return None;
    }
    let size = blocks.size();
    let built = world.blocks.built.get(&owner);
    // In cells; one step along `d` is still one metre of the world.
    let o = inverse.transform_point3(origin) / size;
    let d = inverse.transform_vector3(dir) / size;
    let reach = if whole { Cell::ZERO } else { built.map_or(Cell::ZERO, |b| b.reach) };
    let (lo, hi) = {
        let keys = grid.chunks().keys().map(|k| grid::unkey(*k));
        let (a, b) = keys.fold((Cell::MAX, Cell::MIN), |(a, b), k| (a.min(k), b.max(k)));
        (a * SIDE - reach, b * SIDE + SIDE + reach)
    };
    let span = |lo: Vec3, hi: Vec3| {
        let (mut near, mut far, mut axis) = (0.0_f32, max, 0);
        for i in 0..3 {
            if d[i] == 0.0 {
                if o[i] < lo[i] || o[i] > hi[i] {
                    return None;
                }
                continue;
            }
            let (a, b) = ((lo[i] - o[i]) / d[i], (hi[i] - o[i]) / d[i]);
            if a.min(b) > near {
                (near, axis) = (a.min(b), i);
            }
            far = far.min(a.max(b));
        }
        (near <= far).then_some((near, far, axis))
    };
    let (mut t, far, _) = span(lo.as_vec3(), hi.as_vec3())?;
    let mut cell = (o + d * (t + 1e-5)).floor().as_ivec3().clamp(lo, hi - 1);
    let way = |v: f32| i32::from(v > 0.0) - i32::from(v < 0.0);
    let step = Cell::new(way(d.x), way(d.y), way(d.z));
    let mut best: Option<BlockHit> = None;
    let mut looked = BTreeSet::new();
    let test = |cell: Cell, best: &mut Option<BlockHit>| {
        let Some(block) = grid.get(cell) else { return };
        let limit = best.as_ref().map_or(max, |b| b.distance);
        let model_of = built.and_then(|b| b.model(block));
        let (t, normal) = match model_of.filter(|_| !whole) {
            Some(m) => {
                let back = turns::inverse(block.turn);
                let from = turns::apply_point(back, (o - cell.as_vec3() - 0.5) * size);
                let along = turns::apply_point(back, d * size);
                let mut hit: Option<(f32, Vec3)> = None;
                for [a, b, c] in &m.triangles {
                    let limit = hit.map_or(limit, |h| h.0);
                    if let Some(t) = crate::pick::ray_tri(from, along, *a, *b, *c).filter(|t| *t <= limit) {
                        let n = (*b - *a).cross(*c - *a);
                        hit = Some((t, if n.dot(along) > 0.0 { -n } else { n }));
                    }
                }
                let Some((t, n)) = hit else { return };
                (t, turns::apply_point(block.turn, n))
            }
            None => {
                let Some((t, _, axis)) = span(cell.as_vec3(), cell.as_vec3() + 1.0).filter(|s| s.0 <= limit) else { return };
                let mut n = Vec3::ZERO;
                n[axis] = -d[axis].signum();
                (t, n)
            }
        };
        if best.as_ref().is_some_and(|b| b.distance <= t) {
            return;
        }
        // The top wins on a slope of 45 degrees: that is where one builds on.
        let (n, unit) = (normal.normalize_or(Vec3::Y), normal.abs().normalize_or(Vec3::Y));
        let axis = if unit.y >= unit.x.max(unit.z) - 1e-3 {
            1
        } else if unit.x >= unit.z {
            0
        } else {
            2
        };
        let mut face = Cell::ZERO;
        face[axis] = if n[axis] < 0.0 { -1 } else { 1 };
        let normal = inverse.transpose().transform_vector3(n).normalize_or(Vec3::Y);
        *best = Some(BlockHit { cell, block, face, point: origin + dir * t, normal, distance: t });
    };
    loop {
        if reach == Cell::ZERO {
            test(cell, &mut best);
        } else {
            for y in -reach.y..=reach.y {
                for z in -reach.z..=reach.z {
                    for x in -reach.x..=reach.x {
                        let c = cell + Cell::new(x, y, z);
                        if grid.get(c).is_some() && looked.insert(c.to_array()) {
                            test(c, &mut best);
                        }
                    }
                }
            }
        }
        // Where the ray leaves this cell.
        let mut next = (f32::INFINITY, 0);
        for i in 0..3 {
            if step[i] != 0 {
                let side = if step[i] > 0 { cell[i] + 1 } else { cell[i] } as f32;
                let at = (side - o[i]) / d[i];
                if at < next.0 {
                    next = (at, i);
                }
            }
        }
        t = next.0;
        if !t.is_finite() || t > far || best.as_ref().is_some_and(|b| b.distance <= t) {
            return best;
        }
        cell[next.1] += step[next.1];
        if cell.cmplt(lo).any() || cell.cmpge(hi).any() {
            return best;
        }
    }
}

/// The piece a point on the surface of a level belongs to.
fn piece_at<'a>(made: &'a BlockWorld, scene: &Scene, owner: ObjectId, point: Vec3) -> Option<&'a Model> {
    let level = made.built.get(&owner)?;
    let blocks = scene.get(owner)?.blocks.as_ref()?;
    let size = blocks.size();
    let p = scene.world_matrix(owner).inverse().transform_point3(point);
    if !p.is_finite() {
        return None;
    }
    let edge = Vec3::splat(0.02) * size;
    let (a, b) = (blocks.cell_at(p - edge) - level.reach, blocks.cell_at(p + edge) + level.reach);
    let cells = (a.y..=b.y).flat_map(|y| (a.z..=b.z).flat_map(move |z| (a.x..=b.x).map(move |x| Cell::new(x, y, z))));
    let mut best: Option<(f32, &Model)> = None;
    for cell in cells {
        let Some(block) = blocks.cells.get(cell) else { continue };
        let Some(model) = level.model(block) else { continue };
        let at = p - blocks.center(cell);
        let b = turned_bounds(&model.bounds, block.turn);
        let away = (at - at.clamp(b.min, b.max)).length();
        // Pieces below come first and win a tie: things stand on them.
        if away <= edge.max_element() && best.is_none_or(|(d, _)| away < d - 1e-4) {
            best = Some((away, model));
        }
    }
    best.map(|b| b.1)
}

/// Name of the surface of the piece at a point.
pub(crate) fn surface_at(world: &World, owner: ObjectId, point: Vec3) -> Option<&str> {
    piece_at(&world.blocks, &world.scene, owner, point).map(|m| m.surface.as_str())
}

/// Whether agents may walk on what a ray hit there. Anything that is no level may be walked on.
pub(crate) fn walkable(made: &BlockWorld, scene: &Scene, id: ObjectId, point: Vec3) -> bool {
    piece_at(made, scene, id, point).is_none_or(|m| m.nav)
}

/// The palettes in use.
pub fn palettes(world: &World) -> impl Iterator<Item = (&str, &palette::Palette)> {
    world.blocks.palettes.iter().filter_map(|(path, l)| Some((path.as_str(), l.palette.as_deref().ok()?)))
}

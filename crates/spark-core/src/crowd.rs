//! Crowds: thousands of copies of an animated model that walk, stand and play clips.
//!
//! A person of a crowd is a few numbers, not an object. The clips of the model are worked out once, as the places of its
//! bones at every thirtieth of a second, and stay on the graphics card; a person only says which two moments it is
//! between, and the vertex shader bends the model. The processor walks the people along their ways and keeps them from
//! stepping on each other.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::instances::{InstanceOptions, PackedInstance, Skin};
use crate::model::{ModelData, Property, unit_quat};
use crate::scene::ObjectId;
use crate::terrain::TerrainId;
use crate::{Color, Mat4, MeshData, MeshId, ModelId, Quat, Vec2, Vec3, World};

/// Moments a second of a clip is stored at.
const RATE: f32 = 30.0;
/// Moments all clips of a crowd may have: 12 bits of a packed person.
const MAX_POSES: usize = 4096;
/// Bones a crowd model may have: 8 bits of a vertex.
const MAX_BONES: usize = 256;
/// Seconds between two clips when the crowd changes them by itself.
const FADE: f32 = 0.25;

/// What a crowd is made of.
#[derive(Clone, Debug)]
pub struct CrowdOptions {
    pub look: InstanceOptions,
    /// Clips to keep, by name; empty = all.
    pub clips: Vec<String>,
    /// Played by who stands and by who walks.
    pub idle: Option<String>,
    pub walk: Option<String>,
    /// Speed at which the feet of the walk clip do not slide (m/s).
    pub walk_speed: f32,
    /// Room a person takes (m).
    pub radius: f32,
    /// The ground to stand on; without one people keep the height of their way.
    pub terrain: Option<TerrainId>,
    /// Turns the model whose front is not +Z (radians).
    pub front: f32,
}

impl Default for CrowdOptions {
    fn default() -> Self {
        Self {
            look: InstanceOptions { distance: 500.0, shadow_distance: 60.0, cell: 16.0, ..Default::default() },
            clips: Vec::new(),
            idle: None,
            walk: None,
            walk_speed: 1.4,
            radius: 0.35,
            terrain: None,
            front: 0.0,
        }
    }
}

/// A clip as the crowd keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct CrowdClip {
    pub name: String,
    pub duration: f32,
    first: u16,
    count: u16,
}

/// One person. Places are relative to the object of the crowd.
#[derive(Clone, Debug)]
pub struct Person {
    pub position: Vec3,
    pub yaw: f32,
    pub scale: f32,
    pub color: Color,
    pub clip: u16,
    /// Seconds into the clip and how fast it goes.
    pub time: f32,
    pub rate: f32,
    pub looping: bool,
    /// The crowd picks the clip: walking or standing.
    auto: bool,
    /// Pose left behind while the clips change, and the seconds still to go.
    old: u16,
    fade: (f32, f32),
    way: Option<Arc<Way>>,
    next: usize,
    pace: f32,
    velocity: Vec2,
    /// Nearest to the next point so far, and the seconds since it got nearer.
    nearest: f32,
    stuck: f32,
}

/// Where a person goes.
#[derive(Debug)]
struct Way {
    points: Vec<Vec3>,
    round: bool,
    /// How many already stand at its end: the next ones stop at the edge of the group.
    arrived: std::sync::atomic::AtomicU32,
}

impl Person {
    pub fn new(position: Vec3) -> Self {
        Self {
            position,
            yaw: 0.0,
            scale: 1.0,
            color: Color::WHITE,
            clip: 0,
            time: 0.0,
            rate: 1.0,
            looping: true,
            auto: true,
            old: 0,
            fade: (0.0, 0.0),
            way: None,
            next: 0,
            pace: 0.0,
            velocity: Vec2::ZERO,
            nearest: f32::MAX,
            stuck: 0.0,
        }
    }

    pub fn is_walking(&self) -> bool {
        self.way.is_some()
    }

    pub fn velocity(&self) -> Vec3 {
        Vec3::new(self.velocity.x, 0.0, self.velocity.y)
    }

    fn change(&mut self, clip: u16, seconds: f32, clips: &[CrowdClip], rate: f32) {
        self.old = moment(&clips[self.clip as usize], self.time, rate).0;
        self.fade = (seconds, seconds);
        self.clip = clip;
        self.time = 0.0;
    }
}

/// The two poses a clip is between at `time`, and how far on the way.
fn moment(clip: &CrowdClip, time: f32, rate: f32) -> (u16, u16, f32) {
    let last = clip.count - 1;
    let t = (time * rate).clamp(0.0, f32::from(last));
    let a = (t as u16).min(last);
    (clip.first + a, clip.first + (a + 1).min(last), t.fract())
}

/// The people that share a model.
#[derive(Debug)]
pub struct Crowd {
    options: CrowdOptions,
    people: Vec<Option<Person>>,
    free: Vec<u32>,
    clips: Vec<CrowdClip>,
    rate: f32,
    idle: u16,
    walk: u16,
    /// The objects that carry the copies, one per piece of the model.
    parts: Vec<ObjectId>,
    cells: Vec<(i32, i32)>,
    /// Objects people step aside for, and how far.
    shy: BTreeMap<ObjectId, f32>,
    dirty: bool,
}

impl Crowd {
    pub fn len(&self) -> usize {
        self.people.len() - self.free.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn options(&self) -> &CrowdOptions {
        &self.options
    }

    pub fn parts(&self) -> &[ObjectId] {
        &self.parts
    }

    pub fn clips(&self) -> &[CrowdClip] {
        &self.clips
    }

    pub fn person(&self, id: u32) -> Option<&Person> {
        self.people.get(id as usize)?.as_ref()
    }

    fn person_mut(&mut self, id: u32) -> Option<&mut Person> {
        self.dirty = true;
        self.people.get_mut(id as usize)?.as_mut()
    }

    pub fn people(&self) -> impl Iterator<Item = (u32, &Person)> {
        self.people.iter().enumerate().filter_map(|(i, p)| p.as_ref().map(|p| (i as u32, p)))
    }

    fn clip(&self, name: &str) -> Result<u16, String> {
        self.clips.iter().position(|c| c.name == name).map(|i| i as u16).ok_or_else(|| {
            let known: Vec<&str> = self.clips.iter().map(|c| c.name.as_str()).collect();
            format!("the crowd has no clip '{name}' (it has: {})", known.join(", "))
        })
    }

    /// Adds a person and returns its number. Numbers of removed people are given out again.
    pub fn add(&mut self, mut person: Person) -> u32 {
        self.dirty = true;
        if person.auto {
            person.clip = self.idle;
            // Nobody should breathe in step with a neighbour.
            let id = self.free.last().map_or(self.people.len(), |&i| i as usize) as u32;
            person.time = crate::instances::hash(id, 7, 3) as f32 / u32::MAX as f32 * self.clips[self.idle as usize].duration;
        }
        match self.free.pop() {
            Some(id) => {
                self.people[id as usize] = Some(person);
                id
            }
            None => {
                self.people.push(Some(person));
                self.people.len() as u32 - 1
            }
        }
    }

    pub fn remove(&mut self, id: u32) -> bool {
        self.dirty = true;
        let there = self.people.get_mut(id as usize).is_some_and(|p| p.take().is_some());
        if there {
            self.free.push(id);
        }
        there
    }

    pub fn clear(&mut self) {
        self.dirty = true;
        self.people.clear();
        self.free.clear();
    }

    /// Sends people along `points`; with `round` they go on from the last to the first.
    pub fn walk(&mut self, ids: &[u32], points: Vec<Vec3>, pace: Option<f32>, round: bool) {
        if points.is_empty() {
            return;
        }
        let pace = pace.unwrap_or(self.options.walk_speed);
        let way = Arc::new(Way { points, round, arrived: Default::default() });
        for &id in ids {
            if let Some(p) = self.person_mut(id) {
                (p.way, p.next, p.pace, p.auto) = (Some(way.clone()), 0, pace, true);
                (p.nearest, p.stuck) = (f32::MAX, 0.0);
            }
        }
    }

    pub fn stop(&mut self, ids: &[u32]) {
        for &id in ids {
            if let Some(p) = self.person_mut(id) {
                p.way = None;
            }
        }
    }

    /// Plays a clip until the next [`Crowd::walk`]; without a name the crowd picks it again.
    pub fn play(&mut self, ids: &[u32], clip: Option<&str>, fade: f32, speed: f32, looping: bool) -> Result<(), String> {
        let clip = clip.map(|name| self.clip(name)).transpose()?;
        let (clips, rate) = (std::mem::take(&mut self.clips), self.rate);
        for &id in ids {
            let Some(p) = self.person_mut(id) else { continue };
            p.auto = clip.is_none();
            if let Some(clip) = clip {
                p.change(clip, fade, &clips, rate);
                (p.rate, p.looping) = (speed, looping);
            }
        }
        self.clips = clips;
        Ok(())
    }

    /// Puts a person somewhere else at once.
    pub fn place(&mut self, id: u32, position: Vec3, yaw: Option<f32>) -> bool {
        let Some(p) = self.person_mut(id) else { return false };
        (p.position, p.velocity) = (position, Vec2::ZERO);
        p.yaw = yaw.unwrap_or(p.yaw);
        true
    }

    /// Numbers of the people within `radius`, nearest first.
    pub fn near(&self, at: Vec3, radius: f32) -> Vec<u32> {
        let mut found: Vec<(f32, u32)> = self.people().map(|(i, p)| (p.position.distance(at), i)).filter(|(d, _)| *d <= radius).collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.into_iter().map(|(_, i)| i).collect()
    }

    /// People keep `radius` away from an object; 0 = no longer.
    pub fn avoid(&mut self, object: ObjectId, radius: f32) {
        if radius > 0.0 {
            self.shy.insert(object, radius);
        } else {
            self.shy.remove(&object);
        }
    }
}

/// All crowds of a world, by their object.
#[derive(Debug, Default)]
pub struct Crowds {
    map: BTreeMap<ObjectId, Crowd>,
    uid: u64,
}

impl Crowds {
    pub fn get(&self, id: ObjectId) -> Option<&Crowd> {
        self.map.get(&id)
    }

    pub fn get_mut(&mut self, id: ObjectId) -> Option<&mut Crowd> {
        self.map.get_mut(&id)
    }

    pub fn clear(&mut self) {
        // The numbers go on: the renderer may still hold the poses of the old level.
        self.map.clear();
    }
}

/// Bones the pieces of the model hang on, without repeats: the node and the way from the mesh to the bone at rest.
#[derive(Default)]
struct Bones {
    list: Vec<(usize, Mat4)>,
    /// Sphere around what each bone carries, in the space of the mesh.
    reach: Vec<(Vec3, f32)>,
}

impl Bones {
    fn add(&mut self, node: usize, rest: Mat4) -> u32 {
        let same = |b: &(usize, Mat4)| b.0 == node && b.1.abs_diff_eq(rest, 1e-5);
        self.list.iter().position(same).unwrap_or_else(|| {
            self.list.push((node, rest));
            self.reach.push((Vec3::ZERO, -1.0));
            self.list.len() - 1
        }) as u32
    }

    fn carry(&mut self, bone: usize, p: Vec3) {
        let (center, radius) = &mut self.reach[bone];
        if *radius < 0.0 {
            (*center, *radius) = (p, 0.0);
            return;
        }
        let d = center.distance(p);
        if d > *radius {
            let grown = (*radius + d) * 0.5;
            *center += (p - *center) * ((grown - *radius) / d);
            *radius = grown;
        }
    }
}

/// World matrices of the model's nodes at one moment of a clip.
fn posed(model: &ModelData, order: &[usize], clip: Option<(usize, f32)>) -> Vec<Mat4> {
    let mut local: Vec<(Vec3, Quat, Vec3)> = model.nodes.iter().map(|n| (n.translation, n.rotation, n.scale)).collect();
    if let Some((clip, time)) = clip {
        for ch in &model.clips[clip].channels {
            let Some(v) = local.get_mut(ch.node) else { continue };
            let s = ch.sample(time);
            match ch.property {
                Property::Translation => v.0 = s.truncate(),
                Property::Rotation => v.1 = unit_quat(Quat::from_vec4(s)),
                Property::Scale => v.2 = s.truncate(),
            }
        }
    }
    let mut world = vec![Mat4::IDENTITY; local.len()];
    for &i in order {
        let (t, r, s) = local[i];
        let own = Mat4::from_scale_rotation_translation(s, r, t);
        world[i] = model.nodes[i].parent.map_or(own, |p| world[p] * own);
    }
    world
}

/// Makes a crowd of a model and returns the object that carries it.
pub fn create(world: &mut World, model_id: ModelId, options: CrowdOptions) -> Result<ObjectId, String> {
    let model = world.assets.model(model_id).ok_or("the model was unloaded")?.clone();
    let mut order: Vec<usize> = Vec::with_capacity(model.nodes.len());
    let mut stack: Vec<usize> = (0..model.nodes.len()).filter(|&i| model.nodes[i].parent.is_none()).collect();
    while let Some(i) = stack.pop() {
        order.push(i);
        stack.extend_from_slice(&model.nodes[i].children);
    }

    // 1. The pieces: whose vertices follow which bones.
    let mut bones = Bones::default();
    let mut pieces: Vec<(MeshId, Vec<PackedInstance>, crate::Material)> = Vec::new();
    for (i, node) in model.nodes.iter().enumerate() {
        for p in node.mesh.and_then(|m| model.meshes.get(m)).into_iter().flatten() {
            let Some(mesh) = world.assets.mesh(p.mesh) else { continue };
            let skin = node.skin.and_then(|s| model.skins.get(s)).zip(p.skin.as_ref());
            let mut vertices: Vec<[u32; 2]> = Vec::with_capacity(mesh.vertices.len());
            let mut numbers: HashMap<u16, u32> = HashMap::new();
            for (k, v) in mesh.vertices.iter().enumerate() {
                let at = Vec3::from_array(v.position);
                let (mut joints, mut weights) = ([0; 4], [0; 4]);
                match skin.and_then(|(s, w)| Some((s, w.joints.get(k)?, w.weights.get(k)?))) {
                    Some((skin, js, ws)) => {
                        for n in 0..4 {
                            let Some(&bone) = skin.joints.get(js[n] as usize).filter(|_| ws[n] > 0.0) else { continue };
                            let rest = skin.inverse_bind.get(js[n] as usize).copied().unwrap_or(Mat4::IDENTITY);
                            joints[n] = *numbers.entry(js[n]).or_insert_with(|| bones.add(bone, rest));
                            weights[n] = (ws[n] * 255.0).round() as u32;
                            bones.carry(joints[n] as usize, at);
                        }
                    }
                    None => {
                        (joints[0], weights[0]) = (bones.add(i, Mat4::IDENTITY), 255);
                        bones.carry(joints[0] as usize, at);
                    }
                }
                let word = |v: [u32; 4]| (0..4).fold(0, |w, n| w | (v[n] & 255) << (n * 8));
                vertices.push([word(joints), word(weights)]);
            }
            // Two vertices a record, in its whole-number fields.
            let records = vertices.chunks(2).map(|pair| {
                let b = pair.get(1).copied().unwrap_or_default();
                PackedInstance { rotation: pair[0], tint: b[0], header: b[1], ..Default::default() }
            });
            pieces.push((p.mesh, records.collect(), p.material));
        }
    }
    if pieces.is_empty() {
        return Err("the model has no meshes".into());
    }
    if bones.list.len() > MAX_BONES {
        return Err(format!("the model moves {} bones, a crowd takes at most {MAX_BONES}", bones.list.len()));
    }

    // 2. The clips, moment by moment.
    let mut wanted: Vec<usize> = Vec::new();
    let named: Vec<&String> = options.clips.iter().chain(&options.idle).chain(&options.walk).collect();
    for name in &named {
        let found = model.clips.iter().position(|c| c.name == **name).ok_or_else(|| {
            let known: Vec<&str> = model.clips.iter().map(|c| c.name.as_str()).collect();
            format!("the model has no clip '{name}' (it has: {})", known.join(", "))
        })?;
        if !wanted.contains(&found) {
            wanted.push(found);
        }
    }
    if options.clips.is_empty() {
        wanted.extend((0..model.clips.len()).filter(|i| !wanted.contains(i)).collect::<Vec<_>>());
    }
    let seconds: f32 = wanted.iter().map(|&c| model.clips[c].duration).sum();
    let room = MAX_POSES.saturating_sub(wanted.len() * 2 + 1) as f32;
    let rate = RATE.min(room / seconds.max(1e-3));
    let mut clips = Vec::new();
    let mut moments: Vec<Option<(usize, f32)>> = Vec::new();
    for &c in &wanted {
        let clip = &model.clips[c];
        let count = (clip.duration * rate).ceil() as usize + 1;
        clips.push(CrowdClip { name: clip.name.clone(), duration: clip.duration, first: moments.len() as u16, count: count as u16 });
        moments.extend((0..count).map(|i| Some((c, (i as f32 / rate).min(clip.duration)))));
    }
    if clips.is_empty() {
        clips.push(CrowdClip { name: String::new(), duration: 1.0, first: 0, count: 1 });
        moments.push(None);
    }
    let poses = crate::tasks::map(&moments, 8, |&at| {
        let world = posed(&model, &order, at);
        let mut reach = 0.0f32;
        let records: Vec<PackedInstance> = bones
            .list
            .iter()
            .zip(&bones.reach)
            .map(|(&(node, rest), &(center, radius))| {
                let m = world[node] * rest;
                let (scale, rotation, position) = m.to_scale_rotation_translation();
                let scale = scale.element_sum() / 3.0;
                if radius >= 0.0 {
                    reach = reach.max(m.transform_point3(center).length() + radius * scale.abs());
                }
                PackedInstance::new(&crate::instances::Instance { position, rotation, scale, color: Color::WHITE }, 0.0)
            })
            .collect();
        (records, reach)
    });
    let reach = poses.iter().map(|p| p.1).fold(0.0, f32::max);
    let mut records = vec![PackedInstance { header: bones.list.len() as u32, ..Default::default() }];
    records.extend(poses.into_iter().flat_map(|p| p.0));
    let records = Arc::new(records);

    // 3. One set of copies per piece, all under one object.
    let clip = |name: &Option<String>| name.as_ref().and_then(|n| clips.iter().position(|c| c.name == *n));
    let idle = clip(&options.idle).unwrap_or(0) as u16;
    let walk = clip(&options.walk).unwrap_or(idle as usize) as u16;
    let root = world.spawn_empty();
    world.scene[root].name = "crowd".into();
    let look = InstanceOptions { cell: options.look.cell.clamp(4.0, 64.0), solid: None, ..options.look };
    world.crowds.uid += 1;
    let uid = world.crowds.uid;
    let mut parts = Vec::new();
    for (mesh, influences, material) in pieces {
        let id = world.spawn(mesh, material);
        let _ = world.scene.set_parent(id, Some(root));
        world.scene[id].transform = Default::default();
        world.scene[id].lod = levels(world, mesh, reach);
        world.instances.create(id, look, None);
        world.crowds.uid += 1;
        let skin = Skin { influences: (world.crowds.uid, Arc::new(influences)), poses: (uid, records.clone()), reach };
        world.instances.set_skin(id, skin);
        parts.push(id);
    }
    let crowd = Crowd {
        options,
        people: Vec::new(),
        free: Vec::new(),
        clips,
        rate,
        idle,
        walk,
        parts,
        cells: Vec::new(),
        shy: BTreeMap::new(),
        dirty: true,
    };
    world.crowds.map.insert(root, crowd);
    Ok(root)
}

/// Coarser meshes for people farther away. They keep the vertices of the model, so the same weights fit them.
fn levels(world: &mut World, mesh: MeshId, reach: f32) -> Vec<(f32, MeshId)> {
    let Some(data) = world.assets.mesh(mesh) else { return Vec::new() };
    let mut made: Vec<(f32, MeshData)> = Vec::new();
    let mut last = data.indices.len();
    for (share, distance) in [(4, 5.0), (20, 12.0), (100, 30.0)] {
        let target = (data.indices.len() / share).max(120);
        if target * 5 > last * 4 {
            break;
        }
        let finer = MeshData { indices: made.last().map_or_else(|| data.indices.clone(), |m| m.1.indices.clone()), ..data.clone() };
        let indices = crate::simplify::simplify(&finer, target);
        if indices.is_empty() || indices.len() * 5 > last * 4 {
            break;
        }
        last = indices.len();
        made.push((distance * reach, MeshData { indices, ..finer }));
    }
    made.into_iter().map(|(distance, mesh)| (distance, world.assets.add_mesh(mesh))).collect()
}

/// A person as the neighbours see it.
#[derive(Clone, Copy, Default)]
struct Neighbor {
    id: u32,
    key: (i32, i32),
    at: Vec2,
    velocity: Vec2,
    scale: f32,
}

/// People sorted into squares, so that everybody only looks at those next to them.
struct Grid {
    size: f32,
    mask: usize,
    starts: Vec<u32>,
    list: Vec<Neighbor>,
}

impl Grid {
    fn key(size: f32, p: Vec2) -> (i32, i32) {
        ((p.x / size).floor() as i32, (p.y / size).floor() as i32)
    }

    fn slot(&self, k: (i32, i32)) -> usize {
        crate::instances::hash(k.0 as u32, k.1 as u32, 11) as usize & self.mask
    }

    fn new(crowd: &Crowd, size: f32) -> Self {
        let slots = crowd.len().next_power_of_two().max(16);
        let mut grid = Self { size, mask: slots - 1, starts: vec![0; slots + 1], list: Vec::new() };
        let mut entries: Vec<(usize, _)> = Vec::with_capacity(crowd.len());
        for (i, p) in crowd.people() {
            let at = Vec2::new(p.position.x, p.position.z);
            let key = Self::key(size, at);
            let slot = grid.slot(key);
            grid.starts[slot + 1] += 1;
            entries.push((slot, Neighbor { id: i, key, at, velocity: p.velocity, scale: p.scale }));
        }
        for i in 1..grid.starts.len() {
            grid.starts[i] += grid.starts[i - 1];
        }
        let mut at = grid.starts.clone();
        grid.list = vec![Neighbor::default(); entries.len()];
        for (slot, entry) in entries {
            grid.list[at[slot] as usize] = entry;
            at[slot] += 1;
        }
        grid
    }

    fn around(&self, p: Vec2) -> impl Iterator<Item = &Neighbor> {
        let c = Self::key(self.size, p);
        (-1..=1).flat_map(move |z| (-1..=1).map(move |x| (c.0 + x, c.1 + z))).flat_map(move |key| {
            let slot = self.slot(key);
            self.list[self.starts[slot] as usize..self.starts[slot + 1] as usize].iter().filter(move |e| e.key == key)
        })
    }
}

/// Walks everybody on and hands the renderer where they are. Runs once a frame.
pub fn update(world: &mut World, dt: f32) {
    if world.crowds.map.is_empty() {
        return;
    }
    let mut crowds = std::mem::take(&mut world.crowds.map);
    crowds.retain(|&id, _| world.scene.contains(id));
    for (&id, crowd) in &mut crowds {
        if dt <= 0.0 && !crowd.dirty {
            continue;
        }
        let home = world.scene.world_matrix(id).inverse();
        step(world, crowd, &home, dt);
        publish(world, crowd);
        crowd.dirty = false;
    }
    world.crowds.map = crowds;
}

fn step(world: &World, crowd: &mut Crowd, home: &Mat4, dt: f32) {
    let ground = crowd.options.terrain.and_then(|id| world.terrains.get(id));
    let to_ground = ground.and_then(|t| t.object()).map_or(Mat4::IDENTITY, |o| world.scene.world_matrix(o).inverse()) * home.inverse();
    let shy: Vec<(Vec2, f32)> = crowd
        .shy
        .iter()
        .filter(|(o, _)| world.scene.contains(**o))
        .map(|(&o, &r)| {
            let p = home.transform_point3(world.scene.world_position(o));
            (Vec2::new(p.x, p.z), r)
        })
        .collect();
    let radius = crowd.options.radius;
    let sense = (radius * 5.0).max(0.1);
    let grid = Grid::new(crowd, sense);
    let (idle, walk) = (crowd.idle, crowd.walk);
    let (clips, rate, front, stride) = (&crowd.clips, crowd.rate, crowd.options.front, crowd.options.walk_speed.max(0.01));
    crate::tasks::for_each_chunk(&mut crowd.people, 256, |first, chunk| {
        for (i, p) in chunk.iter_mut().enumerate().filter_map(|(i, p)| p.as_mut().map(|p| ((first + i) as u32, p))) {
            let at = Vec2::new(p.position.x, p.position.z);
            // Where to: along the points, and at the last one as near as those who already stand there allow.
            let mut wish = Vec2::ZERO;
            let mut climb = 0.0;
            if let Some(way) = p.way.clone() {
                use std::sync::atomic::Ordering::Relaxed;
                let goal = way.points[p.next];
                let to = Vec2::new(goal.x, goal.z) - at;
                let last = p.next + 1 == way.points.len() && !way.round;
                let group = if last { (way.arrived.load(Relaxed) as f32).sqrt() * radius * 1.5 } else { radius * 2.0 };
                let left = to.length();
                (p.nearest, p.stuck) = if left < p.nearest - radius * 0.2 { (left, 0.0) } else { (p.nearest, p.stuck + dt) };
                if left <= group.max(radius * 0.5) || (last && p.stuck > 0.5 && left < group * 1.5 + radius * 4.0) {
                    if last {
                        way.arrived.fetch_add(1, Relaxed);
                        p.way = None;
                    } else {
                        p.next = (p.next + 1) % way.points.len();
                        p.nearest = f32::MAX;
                    }
                } else {
                    wish = to / left * p.pace;
                    climb = (goal.y - p.position.y) / left;
                }
            }
            let mut push = Vec2::ZERO;
            let mut aside = 0.0f32;
            let ahead = wish.normalize_or_zero();
            for &Neighbor { id, at: other, velocity: v, scale, .. } in grid.around(at) {
                if id == i {
                    continue;
                }
                let rel = other - at;
                let d = rel.length();
                let room = radius * (p.scale + scale);
                if d < room {
                    // Who stands on the same spot goes the way of its number.
                    let away = if d > 1e-4 { -rel / d } else { Vec2::from_angle(i as f32 * 2.4) };
                    push += away * (room - d) * 0.5;
                }
                if ahead != Vec2::ZERO && d < sense && d > 1e-4 {
                    // Somebody in front who does not go the same way as fast: pass them on the free side, on the right
                    // when they come straight at us.
                    let front = rel.dot(ahead) / d;
                    let closing = (wish - v).dot(rel) / d;
                    if front > 0.3 && closing > 0.05 {
                        let side = ahead.perp_dot(rel) / d;
                        aside += if side > -0.1 { -1.0 } else { 1.0 } * front * (1.0 - d / sense) * (closing / p.pace.max(0.1)).min(1.5);
                    }
                }
            }
            for &(center, r) in &shy {
                let rel = at - center;
                let d = rel.length();
                if d < r {
                    push += rel / d.max(1e-3) * (r - d).min(p.pace.max(stride) * 2.0 * dt);
                }
            }
            if wish != Vec2::ZERO {
                wish = (wish + ahead.perp() * aside.clamp(-1.0, 1.0) * p.pace).clamp_length_max(p.pace);
            }
            p.velocity += (wish - p.velocity) * (1.0 - (-8.0 * dt).exp());
            let step = p.velocity * dt + push.clamp_length_max(radius * 0.25 + dt);
            p.position += Vec3::new(step.x, climb * step.length(), step.y);
            if let Some(t) = ground {
                let at = to_ground.transform_point3(p.position);
                p.position.y += t.height(at.x, at.z) - at.y;
            }
            let speed = p.velocity.length();
            if speed > 0.1 * stride && p.way.is_some() {
                let turn = (p.velocity.x.atan2(p.velocity.y) + front - p.yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU);
                p.yaw += (turn - std::f32::consts::PI) * (1.0 - (-10.0 * dt).exp());
            }
            if p.auto {
                let walking = p.way.is_some() || speed > 0.25 * stride;
                let clip = if walking { walk } else { idle };
                if p.clip != clip {
                    p.change(clip, FADE, clips, rate);
                    p.looping = true;
                }
                p.rate = if walking && walk != idle { (speed / stride).max(0.2) } else { 1.0 };
            }
            let clip = &clips[p.clip as usize];
            p.time += p.rate * dt;
            p.time = if p.looping && clip.duration > 0.0 { p.time.rem_euclid(clip.duration) } else { p.time.clamp(0.0, clip.duration) };
            p.fade.0 = (p.fade.0 - dt).max(0.0);
        }
    });
}

fn publish(world: &mut World, crowd: &mut Crowd) {
    let Some(size) = crowd.parts.first().and_then(|&id| world.instances.get(id)).map(|s| s.options().cell) else { return };
    let mut cells: BTreeMap<(i32, i32), Vec<PackedInstance>> = crowd.cells.drain(..).map(|k| (k, Vec::new())).collect();
    let people: Vec<(u32, &Person)> = crowd.people().collect();
    let packed = crate::tasks::map(&people, 512, |&(i, p)| {
        let (a, b, k) = if p.fade.0 > 0.0 {
            (p.old, moment(&crowd.clips[p.clip as usize], p.time, crowd.rate).0, 1.0 - p.fade.0 / p.fade.1)
        } else {
            moment(&crowd.clips[p.clip as usize], p.time, crowd.rate)
        };
        let mut packed = crate::instances::Instance { position: p.position, scale: p.scale, color: p.color, ..Default::default() };
        packed.rotation = Quat::IDENTITY;
        let rank = crate::instances::hash(i, 1, 2) as f32 / u32::MAX as f32;
        let mut packed = PackedInstance::new(&packed, rank);
        let (s, c) = (p.yaw * 0.5).sin_cos();
        let part = |v: f32| u32::from((v * 32767.0).round() as i16 as u16);
        packed.rotation = [part(s) | part(c) << 16, u32::from(a) | u32::from(b) << 12 | ((k * 255.0) as u32) << 24];
        (((p.position.x / size).floor() as i32, (p.position.z / size).floor() as i32), packed)
    });
    for (key, person) in packed {
        cells.entry(key).or_default().push(person);
    }
    for (key, mut items) in cells {
        // The renderer draws the first copies of a cell far away, where it thins out by the rank.
        items.sort_unstable_by_key(|i| i.tint >> 24);
        if !items.is_empty() {
            crowd.cells.push(key);
        }
        let items = Arc::new(items);
        for &part in &crowd.parts {
            world.instances.set_cell(part, key, items.clone());
        }
    }
}

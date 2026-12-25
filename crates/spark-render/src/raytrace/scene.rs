//! The scene as rays see it: an acceleration structure per mesh, one over all objects of the frame, and the materials
//! and pictures their hits are shaded with.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use spark_core::{Mat4, ObjectId, Vec3, World};

use super::store::Store;
use crate::renderer::*;
use crate::resources::*;
use crate::uniforms::LightUniform;

/// Objects and copies in reach of rays; the nearest win.
const MOST_THINGS: usize = 32_768;
/// Lamps that light what a ray hits; the nearest win.
pub(super) const MOST_LAMPS: usize = 64;
/// Bytes of vertices and indices.
const MOST_GEOMETRY: u64 = 768 << 20;
/// Triangles of new meshes taken in per frame, and of bent ones (skinned models) brought up to date.
const NEW_TRIANGLES: u64 = 1_500_000;
const BENT_TRIANGLES: u64 = 300_000;
/// Frames an unused mesh is kept.
const KEPT: u64 = 180;
pub(super) const VERTEX_BYTES: u64 = size_of::<spark_core::Vertex>() as u64;

pub(super) const SEEN: u8 = 1;
const SHADES_SUN: u8 = 2;
const SHADES_LAMPS: u8 = 4;
pub(super) const SEEN_HAIR: u8 = 8;

const UNLIT: u32 = 1;
const RAW_ORM: u32 = 2;
pub(super) const STRANDS: u32 = 4;

/// Matches `struct Thing` in shaders/raytrace.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Thing {
    pub(super) color: [f32; 4],
    pub(super) glow: [f32; 4],
    pub(super) uv: [f32; 4],
    pub(super) surface: [f32; 4],
    pub(super) info: [u32; 4],
}

/// A shape to build again, how urgent it is, and what it will hold (`Shape::holds`).
type Stale = (ShapeKey, f32, (u64, u64, Option<u64>));

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ShapeKey {
    mesh: usize,
    /// A skinned model has a shape of its own.
    owner: Option<ObjectId>,
    /// Has holes: rays ask the picture before they stop.
    masked: bool,
}

pub(super) struct Shape {
    blas: wgpu::Blas,
    pub(super) size: wgpu::BlasTriangleGeometrySizeDescriptor,
    pub(super) at: u64,
    bytes: u64,
    pub(super) index_at: u64,
    triangles: u64,
    /// The mesh and its version, and for a skinned model the pose.
    pub(super) holds: (u64, u64, Option<u64>),
    pub(super) used: u64,
    pub(super) built: u64,
}

/// One object (or one copy) of this frame.
struct Placed {
    key: ShapeKey,
    model: [f32; 12],
    mask: u8,
    distance: f32,
    source: ObjectId,
    /// Color of a copy, packed.
    tint: u32,
}

pub(super) struct Scene {
    pub(super) store: Store,
    shapes: HashMap<ShapeKey, Shape>,
    /// Hair and fur by its object.
    pub(super) coats: HashMap<ObjectId, Shape>,
    pub(super) coat_pass: Option<super::coats::Coats>,
    /// Virtual geometry at a detail of its own.
    fine: super::fine::Fine,
    pub(super) tlas: wgpu::Tlas,
    room: u32,
    filled: usize,
    pub(super) things: wgpu::Buffer,
    pub(super) lamps: wgpu::Buffer,
    pub(super) lamp_count: usize,
    pictures: Vec<wgpu::TextureView>,
    pub(super) pictures_group: Option<wgpu::BindGroup>,
    /// Changes when a buffer or the top structure was replaced.
    pub(super) generation: u64,
    /// Something casts a shadow that no ray can hit.
    pub(super) incomplete: bool,
    full_said: bool,
}

fn storage(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn tlas(device: &wgpu::Device, room: u32) -> wgpu::Tlas {
    device.create_tlas(&wgpu::CreateTlasDescriptor {
        label: Some("spark ray scene"),
        max_instances: room,
        flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
        update_mode: wgpu::AccelerationStructureUpdateMode::Build,
    })
}

/// The largest scale of a placed object.
fn grow_of(m: &[f32; 12]) -> f32 {
    (0..3).map(|i| Vec3::new(m[i], m[i + 4], m[i + 8]).length()).fold(0.0, f32::max)
}

fn triangles_of(vertices: u32, indices: u32, masked: bool) -> wgpu::BlasTriangleGeometrySizeDescriptor {
    let opaque = wgpu::AccelerationStructureGeometryFlags::OPAQUE;
    wgpu::BlasTriangleGeometrySizeDescriptor {
        vertex_format: wgpu::VertexFormat::Float32x3,
        vertex_count: vertices,
        index_format: Some(wgpu::IndexFormat::Uint32),
        index_count: Some(indices),
        flags: if masked { wgpu::AccelerationStructureGeometryFlags::empty() } else { opaque },
    }
}

/// The first three rows, as the graphics card wants them.
fn rows(m: &Mat4) -> [f32; 12] {
    let r = m.transpose().to_cols_array();
    std::array::from_fn(|i| r[i])
}

impl Scene {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let room = 256;
        Self {
            store: Store::new(device, MOST_GEOMETRY),
            shapes: HashMap::new(),
            coats: HashMap::new(),
            coat_pass: None,
            fine: Default::default(),
            tlas: tlas(device, room),
            room,
            filled: 0,
            things: storage(device, "spark ray things", 256 * size_of::<Thing>() as u64),
            lamps: storage(device, "spark ray lamps", (MOST_LAMPS * size_of::<LightUniform>()) as u64),
            lamp_count: 0,
            pictures: Vec::new(),
            pictures_group: None,
            generation: 0,
            incomplete: false,
            full_said: false,
        }
    }

    /// Meshes held, their triangles, bytes of geometry.
    pub(super) fn weight(&self) -> (usize, u64, u64) {
        let all = || self.shapes.values().chain(self.coats.values());
        (all().count(), all().map(|s| s.triangles).sum(), self.store.bytes())
    }

    pub(super) fn pictures(&self) -> &[wgpu::TextureView] {
        &self.pictures
    }

    fn drop_shape(&mut self, key: &ShapeKey) {
        if let Some(shape) = self.shapes.remove(key) {
            self.store.give(shape.at, shape.bytes);
            if key.owner.is_none() {
                self.fine.lost(key.mesh);
            }
        }
    }

    fn drop_unused(&mut self, frame: u64) {
        let old: Vec<ShapeKey> = self.shapes.iter().filter(|(_, s)| s.used + KEPT < frame).map(|(k, _)| *k).collect();
        for key in &old {
            self.drop_shape(key);
        }
        let old: Vec<ObjectId> = self.coats.iter().filter(|(_, s)| s.used + KEPT < frame).map(|(id, _)| *id).collect();
        for id in old {
            self.drop_coat(id);
        }
    }

    pub(super) fn drop_coat(&mut self, id: ObjectId) {
        if let Some(shape) = self.coats.remove(&id) {
            self.store.give(shape.at, shape.bytes);
        }
    }

    /// Room for a shape and its empty structure. `None` = no room.
    pub(super) fn make_shape(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        size: wgpu::BlasTriangleGeometrySizeDescriptor,
        bends: bool,
        frame: u64,
    ) -> Option<Shape> {
        let vertex_bytes = u64::from(size.vertex_count) * VERTEX_BYTES;
        let indices = size.index_count.unwrap_or(0);
        let bytes = vertex_bytes + u64::from(indices) * 4;
        let before = self.store.bytes();
        let at = self.store.take(device, encoder, bytes)?;
        if before != self.store.bytes() {
            self.generation += 1;
        }
        let blas = device.create_blas(
            &wgpu::CreateBlasDescriptor {
                label: Some("spark ray mesh"),
                flags: if bends {
                    wgpu::AccelerationStructureFlags::PREFER_FAST_BUILD
                } else {
                    wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
                },
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            },
            wgpu::BlasGeometrySizeDescriptors::Triangles { descriptors: vec![size.clone()] },
        );
        Some(Shape {
            blas,
            size,
            at,
            bytes,
            index_at: at + vertex_bytes,
            triangles: u64::from(indices / 3),
            holds: (0, u64::MAX, None),
            used: frame,
            built: 0,
        })
    }
}

/// What sees an object of these layers and what it keeps the light from.
pub(super) fn mask_of(world: &World, camera: &spark_core::Camera, layers: u32, casts: bool) -> u8 {
    let sun = casts && world.scene.sun.layers & layers != 0;
    let seen = if layers & camera.layers != 0 { SEEN } else { 0 };
    seen | if sun { SHADES_SUN } else { 0 } | if casts { SHADES_LAMPS } else { 0 }
}

impl Renderer {
    /// Everything within reach of rays. `false` in the second place: a caster was left out.
    fn placed_things(&self, world: &World, reach: f32, camera: &spark_core::Camera) -> (Vec<Placed>, bool) {
        let (scene, assets) = (&world.scene, &world.assets);
        let mut placed = Vec::new();
        let mut complete = true;
        for (id, obj) in scene.iter() {
            let i = id.index() as usize;
            let Some(base) = obj.mesh else { continue };
            let m = &obj.material;
            if !self.world_visible.get(i).copied().unwrap_or(false) || m.is_transparent() {
                continue;
            }
            let model = crate::scene::face_camera(self.world_matrices[i], m.billboard, camera);
            let mask = mask_of(world, camera, m.layers, m.cast_shadow);
            if mask == 0 {
                continue;
            }
            let uploaded = |mesh: spark_core::MeshId| {
                let known = matches!(self.meshes.get(mesh.0 as usize), Some(Some(_)));
                // A far picture always faces the camera: from anywhere else it is a card.
                (known && assets.impostor(mesh).is_none()).then_some(mesh.0 as usize)
            };
            // The level that is drawn, or the coarsest real mesh before it.
            let level = |distance: f32| {
                let drawn = obj.mesh_at(distance).and_then(uploaded);
                drawn.or_else(|| {
                    let before = obj.lod.iter().filter(|l| l.0 <= distance).filter_map(|l| Some((l.0, uploaded(l.1)?)));
                    before.max_by(|a, b| a.0.total_cmp(&b.0)).map(|l| l.1).or_else(|| uploaded(base))
                })
            };
            let key = |mesh: usize, owner: Option<ObjectId>| {
                let cutoff = m.alpha_cutoff;
                let holes = self.meshes[mesh].as_ref().is_some_and(|g| g.has_alpha);
                let texture = m.texture.and_then(|t| self.textures.get(t.0 as usize)).is_some_and(|t| t.has_alpha);
                let masked = obj.terrain().is_none() && cutoff > 0.0 && (holes || m.color.a < cutoff || texture);
                // So have stand-ins, right where a ray starts: see `Thing::surface`.
                let masked = masked || assets.mesh_clusters(spark_core::MeshId(mesh as u32)).is_some();
                ShapeKey { mesh, owner, masked }
            };
            let bounds = obj.local_bounds();
            if let Some(set) = world.instances.get(id) {
                if set.skin().is_some() {
                    complete &= !m.cast_shadow;
                    continue;
                }
                let options = set.options();
                // Farther on the copies thin out one by one.
                let reach = reach.min(options.distance * options.thin_from.clamp(0.0, 1.0));
                let grow = model.x_axis.truncate().length().max(model.y_axis.truncate().length()).max(model.z_axis.truncate().length());
                for cell in set.cells() {
                    let middle = model.transform_point3((cell.bounds.min + cell.bounds.max) * 0.5);
                    let radius = (cell.bounds.max - cell.bounds.min).length() * 0.5 * grow;
                    if middle.distance(camera.position) - radius > reach {
                        continue;
                    }
                    for item in cell.items.iter() {
                        let distance = model.transform_point3(Vec3::from_array(item.position)).distance(camera.position);
                        let Some(mesh) = level(distance).filter(|_| distance < reach) else { continue };
                        let copy = item.unpack();
                        let at = Mat4::from_scale_rotation_translation(Vec3::splat(copy.scale), copy.rotation, copy.position);
                        let model = rows(&(model * at));
                        placed.push(Placed { key: key(mesh, None), model, mask, distance, source: id, tint: item.tint & 0xff_ffff });
                    }
                }
                continue;
            }
            let half = if bounds.is_empty() { Vec3::ZERO } else { (bounds.max - bounds.min) * 0.5 };
            let center = model.transform_point3(if bounds.is_empty() { Vec3::ZERO } else { (bounds.min + bounds.max) * 0.5 });
            let radius =
                (model.x_axis.truncate().abs() * half.x + model.y_axis.truncate().abs() * half.y + model.z_axis.truncate().abs() * half.z)
                    .length();
            let to_middle = center.distance(camera.position);
            let distance = (to_middle - radius).max(0.0);
            if distance > reach {
                continue;
            }
            let Some(mesh) = level(to_middle) else { continue };
            let bent = world.animator.gpu_job(id).is_some_and(|job| job.mesh.0 as usize == mesh)
                && self.skinning.as_ref().is_some_and(|s| s.draw(id).is_some());
            // A model that disappears into itself has no inside for the structure to invert.
            if model.determinant().abs() < 1e-30 {
                continue;
            }
            placed.push(Placed { key: key(mesh, bent.then_some(id)), model: rows(&model), mask, distance, source: id, tint: 0xff_ffff });
        }
        if placed.len() > MOST_THINGS {
            placed.select_nth_unstable_by(MOST_THINGS, |a, b| a.distance.total_cmp(&b.distance));
            placed.truncate(MOST_THINGS);
            complete = false;
        }
        (placed, complete)
    }

    /// Brings the rays' scene up to this frame and records the building of what changed.
    pub(super) fn trace_scene(
        &self,
        scene: &mut Scene,
        encoder: &mut wgpu::CommandEncoder,
        world: &World,
        camera: &spark_core::Camera,
        all_now: bool,
    ) {
        let frame = world.time.frame;
        let reach = world.render.rt_distance;
        let (mut placed, mut complete) = self.placed_things(world, reach, camera);
        placed.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        scene.drop_unused(frame);
        scene.fine.receive();
        scene.fine.forget_unused(frame, KEPT);
        let texel = 2.0 * (camera.fov.clamp(1.0, 179.0).to_radians() * 0.5).tan() / self.height.max(1) as f32;

        // What each shape should hold, nearest first.
        let mut wanted: Vec<(ShapeKey, f32)> = Vec::new();
        let mut known = std::collections::HashSet::new();
        for p in &placed {
            if known.insert(p.key) {
                wanted.push((p.key, p.distance));
                let clusters = world.assets.mesh_clusters(spark_core::MeshId(p.key.mesh as u32));
                if let Some(clusters) = clusters.filter(|_| p.key.owner.is_none()) {
                    // The nearest copy decides for all of them.
                    let distance = if camera.ortho.is_some() { 1.0 } else { p.distance };
                    let texel = camera.ortho.map_or(texel, |span| span / self.height.max(1) as f32);
                    let allowed = super::fine::allowed(distance, texel, grow_of(&p.model));
                    scene.fine.want(p.key.mesh, self.mesh_uids[p.key.mesh], clusters, allowed, frame, all_now);
                }
            }
        }
        let mut stale: Vec<Stale> = Vec::new();
        for &(key, distance) in &wanted {
            let Some(mesh) = self.meshes[key.mesh].as_ref() else { continue };
            let pose = key.owner.and_then(|id| self.skinning.as_ref()?.draw(id)?.pose());
            let holds = (self.mesh_uids[key.mesh], mesh.version, pose);
            match scene.shapes.get_mut(&key) {
                Some(shape) => {
                    shape.used = frame;
                    if shape.holds != holds || (key.owner.is_none() && scene.fine.is_ready(key.mesh)) {
                        // The longer it waits the sooner it is its turn; near ones wait less.
                        let waited = frame.saturating_sub(shape.built) as f32;
                        stale.push((key, -waited / (1.0 + distance), holds));
                    }
                }
                None => stale.push((key, f32::MIN * 0.5 + distance, holds)),
            }
        }
        stale.sort_by(|a, b| a.1.total_cmp(&b.1));
        let (mut fresh_left, mut bent_left) = (NEW_TRIANGLES, BENT_TRIANGLES);
        let mut build = Vec::new();
        for (key, _, holds) in stale {
            let Some(mesh) = self.meshes[key.mesh].as_ref() else { continue };
            let triangles = u64::from(mesh.index_count / 3);
            let known = scene.shapes.contains_key(&key) && (key.owner.is_some() || !scene.fine.is_ready(key.mesh));
            let left = if known { &mut bent_left } else { &mut fresh_left };
            if !all_now {
                if *left == 0 {
                    continue;
                }
                *left = left.saturating_sub(triangles);
            }
            if self.trace_shape(scene, encoder, key, holds, frame) {
                build.push(key);
            } else if !std::mem::replace(&mut scene.full_said, true) {
                log::warn!(
                    "ray tracing: no room for more geometry ({} MB); the farthest meshes stay out of the rays' sight",
                    scene.store.bytes() >> 20
                );
            }
        }

        let (coats, coats_to_build, all_coats) = self.trace_coats(scene, encoder, world, camera, all_now);
        complete &= all_coats;
        self.trace_things(scene, world, &placed, &coats, &mut complete);
        scene.incomplete = !complete;
        self.queue.write_buffer(
            &scene.lamps,
            0,
            bytemuck::cast_slice(&{
                let lamps = crate::lighting::nearest_lights(
                    &world.scene,
                    camera.position,
                    (&self.world_matrices, &self.world_visible),
                    reach,
                    MOST_LAMPS,
                );
                scene.lamp_count = lamps.len();
                lamps
            }),
        );

        let entries: Vec<wgpu::BlasBuildEntry> = build
            .iter()
            .filter_map(|key| scene.shapes.get(key))
            .chain(coats_to_build.iter().filter_map(|id| scene.coats.get(id)))
            .map(|shape| wgpu::BlasBuildEntry {
                blas: &shape.blas,
                geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                    size: &shape.size,
                    vertex_buffer: &scene.store.buffer,
                    first_vertex: (shape.at / VERTEX_BYTES) as u32,
                    vertex_stride: VERTEX_BYTES,
                    index_buffer: Some(&scene.store.buffer),
                    first_index: Some((shape.index_at / 4) as u32),
                    transform_buffer: None,
                    transform_buffer_offset: None,
                }]),
            })
            .collect();
        encoder.build_acceleration_structures(&entries, [&scene.tlas]);
    }

    /// Copies the triangles of a mesh to the rays and makes its structure, both unless they are there. `false` = no room.
    fn trace_shape(
        &self,
        scene: &mut Scene,
        encoder: &mut wgpu::CommandEncoder,
        key: ShapeKey,
        holds: (u64, u64, Option<u64>),
        frame: u64,
    ) -> bool {
        let Some(mesh) = self.meshes[key.mesh].as_ref() else { return false };
        let cut = if key.owner.is_none() { scene.fine.take(key.mesh) } else { None };
        if let Some(cut) = cut.filter(|c| !c.indices.is_empty()) {
            return self.trace_cut(scene, encoder, key, &cut, holds, frame);
        }
        let vertex_bytes = mesh.vertex_count as u64 * VERTEX_BYTES;
        let index_bytes = u64::from(mesh.index_count) * 4;
        let same_mesh = scene.shapes.get(&key).is_some_and(|s| {
            s.size.vertex_count as usize == mesh.vertex_count && s.size.index_count == Some(mesh.index_count) && s.holds.0 == holds.0
        });
        if !same_mesh {
            scene.drop_shape(&key);
            let size = triangles_of(mesh.vertex_count as u32, mesh.index_count, key.masked);
            let Some(shape) = scene.make_shape(&self.device, encoder, size, key.owner.is_some(), frame) else { return false };
            scene.shapes.insert(key, shape);
        }
        let Some(shape) = scene.shapes.get_mut(&key) else { return false };
        let bent = key.owner.and_then(|id| self.skinning.as_ref()?.draw(id));
        let vertices = bent.map_or(&mesh.vertices, |draw| &draw.vertices);
        encoder.copy_buffer_to_buffer(vertices, 0, &scene.store.buffer, shape.at, vertex_bytes.min(vertices.size()));
        if shape.holds.1 != holds.1 {
            encoder.copy_buffer_to_buffer(&mesh.indices, 0, &scene.store.buffer, shape.index_at, index_bytes);
        }
        shape.holds = holds;
        shape.built = frame;
        true
    }

    /// Puts a cut of virtual geometry in the place of the mesh of its slot.
    fn trace_cut(
        &self,
        scene: &mut Scene,
        encoder: &mut wgpu::CommandEncoder,
        key: ShapeKey,
        cut: &super::fine::Cut,
        holds: (u64, u64, Option<u64>),
        frame: u64,
    ) -> bool {
        use wgpu::util::DeviceExt;
        if let Some(old) = scene.shapes.remove(&key) {
            scene.store.give(old.at, old.bytes);
        }
        let size = triangles_of(cut.vertices.len() as u32, cut.indices.len() as u32, key.masked);
        let Some(mut shape) = scene.make_shape(&self.device, encoder, size, false, frame) else {
            scene.fine.refuse(key.mesh);
            return false;
        };
        // Copied in the order of the frame: the buffer may still move to a bigger one.
        let mut copy = |bytes: &[u8], to: u64| {
            let staging = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("spark ray cut"),
                contents: bytes,
                usage: wgpu::BufferUsages::COPY_SRC,
            });
            encoder.copy_buffer_to_buffer(&staging, 0, &scene.store.buffer, to, bytes.len() as u64);
        };
        copy(bytemuck::cast_slice(&cut.vertices), shape.at);
        copy(bytemuck::cast_slice(&cut.indices), shape.index_at);
        (shape.holds, shape.built) = (holds, frame);
        scene.shapes.insert(key, shape);
        true
    }

    /// Fills the top structure, the materials and the pictures.
    fn trace_things(&self, scene: &mut Scene, world: &World, placed: &[Placed], coats: &[super::coats::Coat], complete: &mut bool) {
        let all = placed.len() + coats.len();
        if all > scene.room as usize {
            scene.room = (all as u32).next_power_of_two();
            scene.tlas = tlas(&self.device, scene.room);
            scene.filled = 0;
            scene.generation += 1;
        }
        let mut pictures = Pictures { views: vec![self.white.view.clone()], known: HashMap::new() };
        let mut records: Vec<Thing> = Vec::with_capacity(placed.len());
        let mut known: HashMap<(ShapeKey, ObjectId, u32), u32> = HashMap::new();
        let slots = scene.tlas.get_mut_slice(0..scene.room as usize).unwrap_or_default();
        let mut count = 0;
        for p in placed {
            let Some(shape) = scene.shapes.get(&p.key) else {
                *complete &= p.mask & (SHADES_SUN | SHADES_LAMPS) == 0;
                continue;
            };
            let record = *known.entry((p.key, p.source, p.tint)).or_insert_with(|| {
                records.push(self.trace_record(
                    world,
                    p,
                    shape,
                    scene.fine.error(p.key.mesh).filter(|_| p.key.owner.is_none()),
                    &mut pictures,
                ));
                records.len() as u32 - 1
            });
            if let Some(slot) = slots.get_mut(count) {
                *slot = Some(wgpu::TlasInstance::new(&shape.blas, p.model, record, p.mask));
                count += 1;
            }
        }
        for coat in coats {
            let (Some(shape), Some(slot)) = (scene.coats.get(&coat.id), slots.get_mut(count)) else { continue };
            records.push(super::coats::thing(shape, &coat));
            // Its strands lie in the world already.
            *slot = Some(wgpu::TlasInstance::new(&shape.blas, rows(&Mat4::IDENTITY), records.len() as u32 - 1, coat.mask));
            count += 1;
        }
        for slot in slots.iter_mut().take(scene.filled).skip(count) {
            *slot = None;
        }
        scene.filled = count;
        let bytes = (records.len().max(1) * size_of::<Thing>()) as u64;
        if scene.things.size() < bytes {
            scene.things = storage(&self.device, "spark ray things", bytes.next_power_of_two());
            scene.generation += 1;
        }
        self.queue.write_buffer(&scene.things, 0, bytemuck::cast_slice(&records));
        // The list must be full: white fills what is left.
        pictures.views.resize(super::PICTURES as usize, self.white.view.clone());
        if scene.pictures != pictures.views {
            scene.pictures = pictures.views;
            scene.pictures_group = None;
        }
    }

    fn trace_record(&self, world: &World, p: &Placed, shape: &Shape, cut: Option<f32>, pictures: &mut Pictures) -> Thing {
        let obj = &world.scene[p.source];
        let m = &obj.material;
        let color = m.color.to_linear();
        let emissive = m.emissive.to_linear();
        let tint = [0, 8, 16].map(|s| {
            let v = (p.tint >> s & 255) as f32 / 255.0;
            v * v
        });
        let texture = |t: Option<spark_core::TextureId>| t.map(|t| t.0 as usize).filter(|&t| t < self.textures.len());
        let mut flags = if m.unlit { UNLIT } else { 0 };
        let mut orm = 0;
        // The ground: its picture is a sheet of all layers, so the smallest level of it, their average, stands for them.
        let ground = obj.terrain().is_some();
        if let Some(t) = texture(m.orm_map).filter(|_| m.pbr && !ground) {
            let data = self.data_textures.get(&(self.texture_uids[t], MapRole::Data));
            if data.is_none() {
                flags |= RAW_ORM;
            }
            orm = pictures.slot(data.unwrap_or(&self.textures[t].view));
        }
        let mut picture = |t: Option<usize>| t.map_or(0, |t| pictures.slot(&self.textures[t].view));
        let base = picture(texture(m.texture));
        let glow = picture(texture(m.emissive_map));
        let sharp = |slot: u32| sharpness(&pictures.views[slot as usize]);
        // Rays meet a coarser version of virtual geometry than the one they start from: what they hit nearer than the two
        // are apart is the surface itself.
        let clusters = world.assets.mesh_clusters(spark_core::MeshId(p.key.mesh as u32));
        let skin = clusters.map_or(0.0, |c| cut.unwrap_or(c.table.stand_in_error) * grow_of(&p.model));
        Thing {
            color: [color[0] * tint[0], color[1] * tint[1], color[2] * tint[2], color[3]],
            glow: [emissive[0], emissive[1], emissive[2], m.alpha_cutoff],
            uv: if ground { [1e3, 1e3, 0.0, 0.0] } else { [m.tiling.x, m.tiling.y, m.offset.x, m.offset.y] },
            surface: if m.pbr { [m.metallic, m.roughness, skin, 0.0] } else { [0.0, 1.0, skin, 0.0] },
            info: [
                (shape.at / 4) as u32,
                (shape.index_at / 4) as u32,
                base | glow << 10 | orm << 20,
                flags | sharp(base) << 8 | sharp(glow) << 14 | sharp(orm) << 20,
            ],
        }
    }
}

/// Half the logarithm of the number of texels, in quarters: six bits.
fn sharpness(view: &wgpu::TextureView) -> u32 {
    let size = view.texture().size();
    ((size.width * size.height) as f32).log2().mul_add(2.0, 0.5).clamp(0.0, 63.0) as u32
}

/// The pictures of a frame's materials in the order they are asked for. The first is white: no picture.
struct Pictures {
    views: Vec<wgpu::TextureView>,
    known: HashMap<wgpu::TextureView, u32>,
}

impl Pictures {
    fn slot(&mut self, view: &wgpu::TextureView) -> u32 {
        if let Some(&slot) = self.known.get(view) {
            return slot;
        }
        if self.views.len() >= super::PICTURES as usize {
            return 0;
        }
        let slot = self.views.len() as u32;
        self.views.push(view.clone());
        self.known.insert(view.clone(), slot);
        slot
    }
}

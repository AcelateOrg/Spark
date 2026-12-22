//! Shadow maps of point, spot and rectangle lights: one depth atlas shared by every lamp.
//!
//! The atlas is a texture array of square pages. A page is cut into equal tiles of one size class, so lamps of the same
//! importance share pages and a freed tile is always reusable. A spot light needs one tile (its own cone), a point or
//! rectangle light six (a cube). A lamp's tile is `RenderSettings::light_shadow_size` pixels when the camera is inside
//! or near its range and a half or a quarter of that further away.
//!
//! A tile is drawn again only when its picture would change: every caster in reach adds its transform, mesh and
//! coverage to the hash of the faces it touches (see [`LampShadows::plan`]). A street of lamps over parked cars costs
//! nothing after the first frame, and a passer-by costs the faces they walk through.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use spark_core::{Mat4, ObjectId, Vec3, tasks};

use crate::consts::SHADOW_FORMAT;
use crate::lighting::cube_face_mask;
use crate::uniforms::LightUniform;

/// Near plane of a lamp's shadow cameras, meters.
use crate::limits::LIGHT_SHADOW_NEAR;
/// Faces of all shadowed lamps of one frame.
pub(crate) use crate::limits::MAX_LAMP_FACES;

/// Size classes: full, half, quarter.
const CLASSES: u8 = 3;
/// Most pages of the atlas. At the default 512 px a page is 16 MiB.
const MAX_PAGES: usize = 16;
/// A cone wider than this is drawn as a cube: one projection would waste most of its texels on the rim.
const MAX_CONE: f32 = 2.1;
/// Extra opening of a spot's shadow camera, so the filter taps at the rim of the cone stay inside the tile.
const CONE_MARGIN: f32 = 0.06;
/// Reach over the distance to the lamp (1 = the camera is inside the range) from which a lamp gets the full / half size.
const CLASS_SCORE: [f32; 2] = [0.5, 0.2];
/// A lamp keeps its class until its score passes the limit by this factor: no reallocation while walking on the line.
const CLASS_HYSTERESIS: f32 = 1.2;

/// Matches `struct SparkLampFace` in spark-core/src/shaders/sky.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct LampFace {
    /// World to the clip space of this face.
    pub(crate) view_proj: [[f32; 4]; 4],
    /// Atlas place of the tile: corner u, v, side (all in 0..1 of the page), page.
    pub(crate) tile: [f32; 4],
    /// One pixel of the tile in tile units, tangent of the half opening, 0, 0.
    pub(crate) info: [f32; 4],
}

/// A light that asked for shadows this frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LampRequest {
    pub(crate) id: ObjectId,
    /// Its entry in the frame's light list.
    pub(crate) light: usize,
    /// Distance from the camera to the edge of the range (0 = inside).
    pub(crate) distance: f32,
    pub(crate) shape: LampShape,
}

/// Everything about a lamp that its shadow cameras depend on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LampShape {
    pub(crate) position: Vec3,
    pub(crate) range: f32,
    /// Direction, up and full opening (radians) of a spot light.
    pub(crate) cone: Option<(Vec3, Vec3, f32)>,
    /// Render layers this light works on: objects on none of them cast no shadow for it.
    pub(crate) layers: u32,
}

impl LampShape {
    fn faces(&self) -> usize {
        if self.single() { 1 } else { 6 }
    }

    fn single(&self) -> bool {
        self.cone.is_some_and(|(_, _, angle)| angle + CONE_MARGIN < MAX_CONE)
    }

    fn view_proj(&self, face: usize) -> (Mat4, f32) {
        match self.cone {
            Some((direction, up, angle)) if self.single() => {
                let open = angle + CONE_MARGIN;
                let proj = spark_core::glam::camera::rh::proj::directx::perspective(
                    open,
                    1.0,
                    LIGHT_SHADOW_NEAR,
                    self.range.max(LIGHT_SHADOW_NEAR * 4.0),
                );
                (proj * spark_core::glam::camera::rh::view::look_to_mat4(self.position, direction, up), (open * 0.5).tan())
            }
            _ => (crate::lighting::light_face_view_proj(self.position, self.range, face), 1.0),
        }
    }

    /// Faces a sphere can touch, one bit each.
    fn face_mask(&self, center: Vec3, radius: f32) -> u8 {
        let to = center - self.position;
        match self.cone {
            Some((direction, _, angle)) if self.single() => {
                // Sphere against the circumscribed cone of the square frustum.
                let half = (((angle + CONE_MARGIN) * 0.5).tan() * std::f32::consts::SQRT_2).atan();
                let along = to.dot(direction);
                let aside = (to.length_squared() - along * along).max(0.0).sqrt();
                u8::from(aside * half.cos() - along * half.sin() <= radius)
            }
            _ => cube_face_mask(to, radius),
        }
    }

    fn reaches(&self, center: Vec3, radius: f32) -> bool {
        center.distance_squared(self.position) < (self.range + radius) * (self.range + radius)
    }
}

/// One object that can cast into lamp shadows, with a hash of everything that shapes its silhouette.
#[derive(Clone, Copy)]
pub(crate) struct LampCaster {
    pub(crate) id: ObjectId,
    pub(crate) center: Vec3,
    pub(crate) radius: f32,
    pub(crate) layers: u32,
    pub(crate) hash: u64,
}

/// The faces of one lamp to draw this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LampRender {
    /// Index into [`LampShadows::lamps`].
    pub(crate) lamp: usize,
    pub(crate) faces: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tile {
    page: u16,
    index: u16,
}

pub(crate) struct Lamp {
    pub(crate) id: ObjectId,
    pub(crate) shape: LampShape,
    class: u8,
    tiles: [Tile; 6],
    /// Hash of the casters each tile was last drawn with (`None` = never drawn for this shape).
    drawn: [Option<u64>; 6],
    /// Frame counter of the last draw, for a limited number of updates per frame.
    drawn_at: u64,
    live: bool,
}

struct Page {
    class: u8,
    used: Vec<bool>,
}

impl Page {
    fn is_empty(&self) -> bool {
        !self.used.contains(&true)
    }
}

struct Atlas {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    pages: Vec<wgpu::TextureView>,
}

#[derive(Default)]
pub(crate) struct LampShadows {
    /// Side of a full-size tile, pixels.
    size: u32,
    /// Full-size tiles along a page's edge.
    edge: u32,
    pages: Vec<Page>,
    pub(crate) lamps: Vec<Lamp>,
    /// Face table of this frame, in the order `Light::params.y` points into it.
    pub(crate) faces: Vec<LampFace>,
    atlas: Option<Atlas>,
    frame: u64,
    /// Bumped whenever the texture is a new one: the frame bind group must follow.
    pub(crate) generation: u64,
}

impl LampShadows {
    /// Forget every lamp: a new level, or a frame whose commands were thrown away.
    pub(crate) fn clear(&mut self) {
        self.lamps.clear();
        self.pages.clear();
        self.faces.clear();
    }

    pub(crate) fn active(&self) -> bool {
        !self.lamps.is_empty()
    }

    pub(crate) fn view(&self) -> Option<&wgpu::TextureView> {
        self.atlas.as_ref().map(|a| &a.view)
    }

    /// Gives the closest `max` requests their tiles and writes the first face of each into its light's `params.y`
    /// (plus one; 0 = no shadow) and into `params.z` whether it is a cube.
    pub(crate) fn assign(
        &mut self,
        mut requests: Vec<LampRequest>,
        max: usize,
        size: u32,
        max_dimension: u32,
        lights: &mut [LightUniform],
    ) {
        self.frame += 1;
        requests.sort_by(|a, b| a.distance.total_cmp(&b.distance).then(a.id.index().cmp(&b.id.index())));
        requests.truncate(max);
        if size != self.size {
            self.clear();
            self.atlas = None;
            self.size = size;
            // Four full tiles across keep pages small; a very large tile gets fewer per page.
            self.edge = if size <= 1024 { 4 } else { 2 }.min(max_dimension / size).max(1);
        }
        let old: HashMap<ObjectId, usize> = self.lamps.iter().enumerate().map(|(i, l)| (l.id, i)).collect();
        for lamp in &mut self.lamps {
            lamp.live = false;
        }
        // Free first, then allocate: a lamp that changes its class can take the tile another one gives up.
        let mut wanted = Vec::with_capacity(requests.len());
        for r in &requests {
            let at = old.get(&r.id).copied();
            let class = pick_class(r, at.map(|i| self.lamps[i].class));
            if let Some(i) = at {
                let lamp = &mut self.lamps[i];
                let keeps = lamp.class == class && lamp.shape.faces() == r.shape.faces();
                lamp.live = keeps;
                if keeps && lamp.shape != r.shape {
                    lamp.shape = r.shape;
                    lamp.drawn = [None; 6];
                }
            }
            wanted.push(class);
        }
        let mut lamps = std::mem::take(&mut self.lamps);
        lamps.retain(|lamp| {
            if !lamp.live {
                for tile in &lamp.tiles[..lamp.shape.faces()] {
                    self.pages[tile.page as usize].used[tile.index as usize] = false;
                }
            }
            lamp.live
        });
        self.lamps = lamps;
        let mut kept: HashMap<ObjectId, usize> = self.lamps.iter().enumerate().map(|(i, l)| (l.id, i)).collect();
        self.faces.clear();
        for (r, &class) in requests.iter().zip(&wanted) {
            let faces = r.shape.faces();
            if self.faces.len() + faces > MAX_LAMP_FACES {
                break;
            }
            let i = match kept.get(&r.id) {
                Some(&i) => i,
                None => {
                    // A full atlas gives a smaller tile before it gives none.
                    let Some((class, tiles)) = (class..CLASSES).find_map(|c| self.allocate(c, faces).map(|t| (c, t))) else { continue };
                    self.lamps.push(Lamp { id: r.id, shape: r.shape, class, tiles, drawn: [None; 6], drawn_at: 0, live: true });
                    kept.insert(r.id, self.lamps.len() - 1);
                    self.lamps.len() - 1
                }
            };
            let first = self.faces.len();
            for face in 0..faces {
                let entry = self.face(i, face);
                self.faces.push(entry);
            }
            lights[r.light].params[1] = (first + 1) as f32;
            lights[r.light].params[2] = if faces == 6 { 1.0 } else { 0.0 };
        }
    }

    fn face(&self, lamp: usize, face: usize) -> LampFace {
        let lamp = &self.lamps[lamp];
        let (view_proj, tan) = lamp.shape.view_proj(face);
        let across = self.edge << lamp.class;
        let tile = lamp.tiles[face];
        let side = 1.0 / across as f32;
        let (x, y) = (u32::from(tile.index) % across, u32::from(tile.index) / across);
        LampFace {
            view_proj: view_proj.to_cols_array_2d(),
            tile: [x as f32 * side, y as f32 * side, side, f32::from(tile.page)],
            info: [1.0 / (self.size >> lamp.class) as f32, tan, 0.0, 0.0],
        }
    }

    /// Tiles of `class` for every face, or none at all.
    fn allocate(&mut self, class: u8, faces: usize) -> Option<[Tile; 6]> {
        let per_page = ((self.edge << class) * (self.edge << class)) as usize;
        let mut tiles = [Tile { page: 0, index: 0 }; 6];
        let mut found = 0;
        let mut take = |pages: &mut [Page], found: &mut usize| {
            // Pages already cut into this class first, so empty pages stay free for another class.
            for reuse in [false, true] {
                for (p, page) in pages.iter_mut().enumerate() {
                    if *found == faces {
                        return;
                    }
                    if page.is_empty() != reuse || (!reuse && page.class != class) {
                        continue;
                    }
                    if reuse {
                        *page = Page { class, used: vec![false; per_page] };
                    }
                    for (index, used) in page.used.iter_mut().enumerate() {
                        if *found < faces && !*used {
                            *used = true;
                            tiles[*found] = Tile { page: p as u16, index: index as u16 };
                            *found += 1;
                        }
                    }
                }
            }
        };
        take(&mut self.pages, &mut found);
        while found < faces && self.pages.len() < MAX_PAGES {
            self.pages.push(Page { class, used: vec![false; per_page] });
            take(&mut self.pages, &mut found);
        }
        if found < faces {
            for tile in &tiles[..found] {
                self.pages[tile.page as usize].used[tile.index as usize] = false;
            }
            return None;
        }
        Some(tiles)
    }

    /// Creates or grows the atlas to the pages in use. The tiles already drawn are copied over.
    pub(crate) fn prepare(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) {
        if self.lamps.is_empty() {
            if self.atlas.take().is_some() {
                self.generation += 1;
            }
            self.pages.clear();
            return;
        }
        let have = self.atlas.as_ref().map_or(0, |a| a.pages.len());
        let need = self.pages.len();
        if need <= have {
            return;
        }
        let side = self.size * self.edge;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark lamp shadows"),
            size: wgpu::Extent3d { width: side, height: side, depth_or_array_layers: need as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SHADOW_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        if let Some(old) = &self.atlas {
            encoder.copy_texture_to_texture(
                old.texture.as_image_copy(),
                texture.as_image_copy(),
                wgpu::Extent3d { width: side, height: side, depth_or_array_layers: have as u32 },
            );
        }
        let view = texture
            .create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
        let pages = (0..need as u32)
            .map(|page| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: page,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        self.atlas = Some(Atlas { texture, view, pages });
        self.generation += 1;
    }

    /// Whether a sphere can cast into any lamp's shadow.
    pub(crate) fn reaches(&self, center: Vec3, radius: f32, layers: u32) -> bool {
        self.lamps.iter().any(|l| l.shape.layers & layers != 0 && l.shape.reaches(center, radius))
    }

    /// Picks the faces whose picture changed since they were drawn. A lamp that is new or moved is always drawn; of the
    /// others at most `updates` per frame, the ones that waited longest first (0 = all of them).
    pub(crate) fn plan(&mut self, casters: &[LampCaster], updates: usize) -> Vec<LampRender> {
        let hashes = tasks::map(&self.lamps, 4, |lamp| {
            let mut hashes = [0u64; 6];
            for c in casters {
                if !lamp.casts(c.id, c.center, c.radius, c.layers) {
                    continue;
                }
                let mask = lamp.shape.face_mask(c.center, c.radius);
                for (face, hash) in hashes.iter_mut().enumerate() {
                    if mask & (1 << face) != 0 {
                        // Order-independent: the draw order of casters may change, the picture does not.
                        *hash = hash.wrapping_add(c.hash);
                    }
                }
            }
            hashes
        });
        let mut urgent = Vec::new();
        let mut changed = Vec::new();
        for (i, (lamp, hashes)) in self.lamps.iter().zip(&hashes).enumerate() {
            let faces = lamp.shape.faces();
            let dirty = (0..faces).fold(0u8, |m, f| if lamp.drawn[f] == Some(hashes[f]) { m } else { m | 1 << f });
            if dirty == 0 {
                continue;
            }
            let render = LampRender { lamp: i, faces: dirty };
            if lamp.drawn[..faces].contains(&None) { urgent.push(render) } else { changed.push(render) }
        }
        if updates > 0 && changed.len() > updates {
            changed.sort_by_key(|r| (self.lamps[r.lamp].drawn_at, r.lamp));
            changed.truncate(updates);
        }
        urgent.append(&mut changed);
        for r in &urgent {
            let lamp = &mut self.lamps[r.lamp];
            lamp.drawn_at = self.frame;
            for (face, hash) in hashes[r.lamp].iter().enumerate() {
                if r.faces & (1 << face) != 0 {
                    lamp.drawn[face] = Some(*hash);
                }
            }
        }
        urgent
    }

    /// Page, corner and side in pixels, and the view-projection of one face.
    pub(crate) fn target(&self, lamp: usize, face: usize) -> (usize, [u32; 3], Mat4) {
        let l = &self.lamps[lamp];
        let across = self.edge << l.class;
        let tile = l.tiles[face];
        let side = self.size >> l.class;
        let at = [u32::from(tile.index) % across * side, u32::from(tile.index) / across * side, side];
        (tile.page as usize, at, l.shape.view_proj(face).0)
    }

    pub(crate) fn page_view(&self, page: usize) -> Option<&wgpu::TextureView> {
        self.atlas.as_ref().and_then(|a| a.pages.get(page))
    }
}

impl Lamp {
    /// The object carrying the light (a bulb mesh around it) would black the whole cube out, so it never casts for its own.
    pub(crate) fn casts(&self, id: ObjectId, center: Vec3, radius: f32, layers: u32) -> bool {
        id != self.id && self.shape.layers & layers != 0 && self.shape.reaches(center, radius)
    }

    pub(crate) fn face_mask(&self, center: Vec3, radius: f32) -> u8 {
        self.shape.face_mask(center, radius)
    }
}

fn pick_class(r: &LampRequest, now: Option<u8>) -> u8 {
    let range = r.shape.range.max(0.01);
    let score = range / (range + r.distance.max(0.0));
    let class = |scale: f32| CLASS_SCORE.iter().position(|limit| score * scale >= *limit).unwrap_or(CLASS_SCORE.len()) as u8;
    match now {
        // Larger only when clearly closer, smaller only when clearly farther.
        Some(now) => now.clamp(class(CLASS_HYSTERESIS), class(1.0 / CLASS_HYSTERESIS)),
        None => class(1.0),
    }
}

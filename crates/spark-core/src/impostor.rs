//! Pictures that stand in for distant objects: a tree 300 m away is a flat card with its photo, taken beforehand from
//! several sides. The renderer turns the card to the camera and shows the closest side.

use crate::{Color, ImageData, Mat4, MeshData, MeshId, TextureId, Vec2, Vec3, Vertex, World};

/// Largest height and width of one picture (px).
const MAX_SIDE: usize = 512;

/// The pictures of a card mesh made by [`World::add_impostor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Impostor {
    /// Sides it was taken from, evenly around the upright axis, left to right in the textures.
    pub views: u32,
    pub color: TextureId,
    pub normal: TextureId,
}

/// One mesh of the object to photograph.
#[derive(Clone, Copy, Debug)]
pub struct Part<'a> {
    pub mesh: &'a MeshData,
    pub place: Mat4,
    pub color: Color,
    pub texture: Option<&'a ImageData>,
    /// Texture repeats.
    pub tiling: Vec2,
    /// Pixels with less alpha are holes.
    pub cutoff: f32,
}

/// The card and its two pictures: color and relief, `views` wide.
pub struct Baked {
    pub mesh: MeshData,
    pub color: ImageData,
    pub normal: ImageData,
}

/// Photographs the parts from `views` sides, each picture `side` pixels high. `None` when there is nothing to see.
pub fn bake(parts: &[Part], views: u32, side: usize) -> Option<Baked> {
    let (views, side) = (views.clamp(1, 32) as usize, side.clamp(8, MAX_SIDE));
    let (mut low, mut high, mut wide) = (f32::INFINITY, f32::NEG_INFINITY, 0.0f32);
    for p in parts {
        for v in &p.mesh.vertices {
            let at = p.place.transform_point3(Vec3::from_array(v.position));
            low = low.min(at.y);
            high = high.max(at.y);
            wide = wide.max(Vec2::new(at.x, at.z).length());
        }
    }
    if !(high > low && wide > 0.0 && wide.is_finite() && (high - low).is_finite()) {
        return None;
    }
    // A thin margin, so filtering never reaches into the next picture.
    let pad = (high - low).max(wide * 2.0) * 1.5 / side as f32;
    let (low, high, wide) = (low - pad, high + pad, wide + pad);
    let across = ((side as f32 * 2.0 * wide / (high - low)).round() as usize).clamp(8, MAX_SIDE);
    let shots = crate::tasks::map(&(0..views).collect::<Vec<_>>(), 1, |&v| {
        let mut shot = Shot {
            w: across,
            h: side,
            depth: vec![f32::NEG_INFINITY; across * side],
            color: vec![[0; 4]; across * side],
            normal: vec![[128, 128, 255, 255]; across * side],
        };
        let a = v as f32 / views as f32 * std::f32::consts::TAU;
        for p in parts {
            shot.draw(p, a, (low, high, wide));
        }
        shot.spread();
        shot
    });
    let mut color = vec![0u8; across * views * side * 4];
    let mut normal = color.clone();
    for (v, shot) in shots.iter().enumerate() {
        for y in 0..side {
            for x in 0..across {
                let to = (y * across * views + v * across + x) * 4;
                color[to..to + 4].copy_from_slice(&shot.color[y * across + x]);
                normal[to..to + 4].copy_from_slice(&shot.normal[y * across + x]);
            }
        }
    }
    let (w, h) = ((across * views) as u32, side as u32);
    let corner =
        |x: f32, y: f32, u: f32, v: f32| Vertex { tangent: [1.0, 0.0, 0.0, 1.0], ..Vertex::new(Vec3::new(x, y, 0.0), Vec3::Z, [u, v]) };
    let mesh = MeshData {
        vertices: vec![
            corner(-wide, low, 0.0, 1.0),
            corner(wide, low, 1.0, 1.0),
            corner(wide, high, 1.0, 0.0),
            corner(-wide, high, 0.0, 0.0),
        ],
        indices: vec![0, 1, 2, 0, 2, 3],
        ..Default::default()
    };
    Some(Baked { mesh, color: ImageData::try_new(w, h, color).ok()?, normal: ImageData::try_new(w, h, normal).ok()? })
}

/// Linear color of the nearest texel of a repeating texture.
fn texel(image: &ImageData, uv: Vec2) -> [f32; 4] {
    if image.width == 0 || image.height == 0 || !uv.is_finite() {
        return [1.0; 4];
    }
    let at = |v: f32, n: u32| ((v - v.floor()) * n as f32) as u32 % n;
    let [r, g, b, a] = image.pixel(at(uv.x, image.width), at(uv.y, image.height)).map(|v| f32::from(v) / 255.0);
    Color::rgba(r, g, b, a).to_linear()
}

struct Shot {
    w: usize,
    h: usize,
    depth: Vec<f32>,
    color: Vec<[u8; 4]>,
    normal: Vec<[u8; 4]>,
}

impl Shot {
    /// Rasterizes a part as seen from the angle `a` around the upright axis.
    fn draw(&mut self, part: &Part, a: f32, (low, high, wide): (f32, f32, f32)) {
        let toward = Vec3::new(a.sin(), 0.0, a.cos());
        let right = Vec3::new(a.cos(), 0.0, -a.sin());
        let turn = part.place.inverse().transpose();
        let tint = part.color.to_linear();
        let points: Vec<(Vec3, Vec3)> = part
            .mesh
            .vertices
            .iter()
            .map(|v| {
                let p = part.place.transform_point3(Vec3::from_array(v.position));
                let n = turn.transform_vector3(Vec3::from_array(v.normal)).normalize_or(toward);
                let at = Vec3::new(
                    (p.dot(right) + wide) / (2.0 * wide) * self.w as f32,
                    (high - p.y) / (high - low) * self.h as f32,
                    p.dot(toward),
                );
                (at, Vec3::new(n.dot(right), n.y, n.dot(toward)))
            })
            .collect();
        for t in part.mesh.indices.as_chunks::<3>().0 {
            let [i, j, k] = t.map(|i| i as usize);
            let (Some(a), Some(b), Some(c)) = (points.get(i), points.get(j), points.get(k)) else { continue };
            let area = (b.0 - a.0).truncate().perp_dot((c.0 - a.0).truncate());
            if area.abs() < 1e-9 || !area.is_finite() {
                continue;
            }
            let min = a.0.min(b.0).min(c.0).floor().max(Vec3::ZERO);
            let max = a.0.max(b.0).max(c.0).ceil();
            for y in min.y as usize..(max.y.max(0.0) as usize).min(self.h) {
                for x in min.x as usize..(max.x.max(0.0) as usize).min(self.w) {
                    let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                    let side = |a: Vec3, b: Vec3| (b.truncate() - a.truncate()).perp_dot(p - a.truncate()) / area;
                    let (wa, wb, wc) = (side(b.0, c.0), side(c.0, a.0), side(a.0, b.0));
                    if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                        continue;
                    }
                    let depth = a.0.z * wa + b.0.z * wb + c.0.z * wc;
                    let at = y * self.w + x;
                    if depth <= self.depth[at] {
                        continue;
                    }
                    let vertices = &part.mesh.vertices;
                    let mix = |f: fn(&Vertex, usize) -> f32, n: usize| {
                        f(&vertices[i], n) * wa + f(&vertices[j], n) * wb + f(&vertices[k], n) * wc
                    };
                    let mut c4: [f32; 4] = std::array::from_fn(|n| mix(|v, n| v.color[n], n) * tint[n]);
                    if let Some(image) = part.texture {
                        let uv = Vec2::new(mix(|v, n| v.uv[n], 0), mix(|v, n| v.uv[n], 1)) * part.tiling;
                        let texel = texel(image, uv);
                        c4 = std::array::from_fn(|n| c4[n] * texel[n]);
                    }
                    if c4[3] < part.cutoff.max(0.05) {
                        continue;
                    }
                    self.depth[at] = depth;
                    let byte = |v: f32| (crate::color::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as u8;
                    self.color[at] = [byte(c4[0]), byte(c4[1]), byte(c4[2]), 255];
                    let mut n = (a.1 * wa + b.1 * wb + c.1 * wc).normalize_or(Vec3::Z);
                    // The back of a leaf is lit like its front.
                    n.z = n.z.abs().max(0.05);
                    let n = n.normalize() * 0.5 + 0.5;
                    self.normal[at] = [(n.x * 255.0) as u8, (n.y * 255.0) as u8, (n.z * 255.0) as u8, 255];
                }
            }
        }
    }

    /// Fills the holes around the picture with the colors of its edge: a filtered edge keeps its color.
    fn spread(&mut self) {
        let mut known: Vec<bool> = self.color.iter().map(|c| c[3] > 0).collect();
        for _ in 0..16 {
            let before = known.clone();
            for y in 0..self.h {
                for x in 0..self.w {
                    let at = y * self.w + x;
                    if before[at] {
                        continue;
                    }
                    let near = [(0, -1), (0, 1), (-1, 0), (1, 0)].into_iter().find_map(|(dx, dy): (isize, isize)| {
                        let (nx, ny) = (x.checked_add_signed(dx)?, y.checked_add_signed(dy)?);
                        (nx < self.w && ny < self.h && before[ny * self.w + nx]).then_some(ny * self.w + nx)
                    });
                    if let Some(from) = near {
                        let [r, g, b, _] = self.color[from];
                        self.color[at] = [r, g, b, 0];
                        self.normal[at] = self.normal[from];
                        known[at] = true;
                    }
                }
            }
        }
    }
}

impl World {
    /// Photographs an object with its children and returns a card mesh to use as its last level of detail.
    pub fn add_impostor(&mut self, id: crate::ObjectId, views: u32, side: usize) -> Option<MeshId> {
        let home = self.scene.world_matrix(id).inverse();
        let mut ids = vec![id];
        let mut parts = Vec::new();
        while let Some(id) = ids.pop() {
            let Some(o) = self.scene.get(id) else { continue };
            ids.extend_from_slice(o.child_ids());
            let Some(mesh) = o.mesh.and_then(|m| self.assets.mesh(m)) else { continue };
            parts.push(Part {
                mesh,
                place: home * self.scene.world_matrix(id),
                color: o.material.color,
                texture: o.material.texture.and_then(|t| self.assets.texture(t)),
                tiling: o.material.tiling,
                cutoff: o.material.alpha_cutoff,
            });
        }
        let baked = bake(&parts, views, side)?;
        Some(self.assets.add_impostor_mesh(baked, views.clamp(1, 32)))
    }
}

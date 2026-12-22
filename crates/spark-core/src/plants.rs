//! Plants made from numbers: grass, bushes and trees for scenes without model files. Everything is one mesh with colors in
//! its vertices, so a whole forest is one material.

use crate::{Color, Material, MeshData, MeshId, ObjectId, Quat, Vec3, Vertex, World};

/// What grows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlantKind {
    /// A tuft of bent blades.
    Grass,
    /// A tuft with blossoms on some of its stems.
    Flowers,
    Bush,
    /// A tree with a round crown.
    Tree,
    /// A conifer.
    Pine,
}

impl PlantKind {
    pub const ALL: [Self; 5] = [Self::Grass, Self::Flowers, Self::Bush, Self::Tree, Self::Pine];

    pub fn name(self) -> &'static str {
        match self {
            Self::Grass => "grass",
            Self::Flowers => "flowers",
            Self::Bush => "bush",
            Self::Tree => "tree",
            Self::Pine => "pine",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }

    /// Usual height (m).
    pub fn height(self) -> f32 {
        match self {
            Self::Grass => 0.45,
            Self::Flowers => 0.5,
            Self::Bush => 1.3,
            Self::Tree => 7.0,
            Self::Pine => 9.0,
        }
    }

    /// How much the wind bends it (`Material::wind`).
    pub fn wind(self) -> f32 {
        match self {
            Self::Grass | Self::Flowers => 1.0,
            Self::Bush => 0.35,
            Self::Tree | Self::Pine => 0.12,
        }
    }

    /// Radius and height of the solid part at the usual height, for what stops a walker.
    pub fn trunk(self) -> Option<(f32, f32)> {
        match self {
            Self::Tree => Some((0.2, 3.0)),
            Self::Pine => Some((0.2, 4.0)),
            _ => None,
        }
    }
}

/// How a plant is made. The same numbers always give the same plant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plant {
    pub kind: PlantKind,
    /// Height (m).
    pub height: f32,
    pub seed: u32,
    /// Share of the leaves or blades that are made, 0..1: the ones left grow wider, so a far copy looks as dense.
    pub detail: f32,
    /// Leaves or blades.
    pub color: Color,
    /// Trunk, or blossoms.
    pub accent: Color,
}

impl Plant {
    pub fn new(kind: PlantKind) -> Self {
        let (color, accent) = match kind {
            PlantKind::Grass => (Color::rgb(0.36, 0.52, 0.18), Color::rgb(0.6, 0.6, 0.3)),
            PlantKind::Flowers => (Color::rgb(0.34, 0.5, 0.2), Color::rgb(0.95, 0.8, 0.25)),
            PlantKind::Bush => (Color::rgb(0.27, 0.43, 0.17), Color::rgb(0.35, 0.26, 0.18)),
            PlantKind::Tree => (Color::rgb(0.33, 0.5, 0.18), Color::rgb(0.36, 0.28, 0.21)),
            PlantKind::Pine => (Color::rgb(0.17, 0.34, 0.2), Color::rgb(0.33, 0.23, 0.16)),
        };
        Self { kind, height: kind.height(), seed: 1, detail: 1.0, color, accent }
    }

    pub fn mesh(&self) -> MeshData {
        let mut b = Builder { mesh: MeshData::default(), seed: self.seed.wrapping_mul(0x9e37_79b1) ^ self.kind as u32, count: 0 };
        let detail = self.detail.clamp(0.02, 1.0);
        let height = if self.height.is_finite() { self.height.max(0.01) } else { self.kind.height() };
        match self.kind {
            PlantKind::Grass | PlantKind::Flowers => self.tuft(&mut b, height, detail),
            PlantKind::Bush => {
                let c = Vec3::Y * height * 0.52;
                self.crown(&mut b, &[(c, Vec3::new(0.62, 0.5, 0.62) * height)], (420.0 * detail) as u32, height * 0.1 / detail.sqrt());
            }
            PlantKind::Tree => self.tree(&mut b, height, detail),
            PlantKind::Pine => self.pine(&mut b, height, detail),
        }
        b.mesh
    }

    fn tuft(&self, b: &mut Builder, height: f32, detail: f32) {
        let blades = ((26.0 * detail) as u32).max(3);
        let steps = if detail > 0.6 { 3 } else { 1 };
        let width = height * 0.045 / detail.sqrt();
        for i in 0..blades {
            let around = b.roll() * std::f32::consts::TAU;
            let out = Vec3::new(around.sin(), 0.0, around.cos());
            let foot = out * b.roll().sqrt() * height * 0.42;
            let turn = b.roll() * std::f32::consts::TAU;
            let lean = Vec3::new(turn.sin(), 0.0, turn.cos());
            let side = Vec3::new(lean.z, 0.0, -lean.x);
            let tall = height * (0.55 + 0.45 * b.roll());
            let bend = tall * (0.15 + 0.4 * b.roll());
            let at = |t: f32| foot + Vec3::Y * tall * t * (1.0 - 0.12 * t) + lean * bend * t * t;
            // Lit like the ground below, not like a wall: grass stays even from every side.
            let normal = |t: f32| (Vec3::Y * 1.6 + lean * (0.2 + t * 0.3)).normalize();
            let shade = 0.8 + 0.35 * b.roll();
            for s in 0..steps {
                let (t0, t1) = (s as f32 / steps as f32, (s + 1) as f32 / steps as f32);
                let w = |t: f32| side * width * (1.0 - t * t);
                let tint = |t: f32| tinted(self.color, shade * (0.35 + 0.65 * t));
                let corners = [(at(t0) - w(t0), t0), (at(t0) + w(t0), t0), (at(t1) + w(t1), t1), (at(t1) - w(t1), t1)];
                let last = s + 1 == steps;
                b.fan(corners.iter().take(if last { 3 } else { 4 }).map(|&(p, t)| {
                    let p = if last && t == t1 { at(1.0) } else { p };
                    (p, normal(t), tint(t))
                }));
            }
            if self.kind == PlantKind::Flowers && i % 4 == 0 {
                let c = at(1.0);
                let r = height * 0.07;
                let petals = (0..6).map(|k| {
                    let a = k as f32 / 6.0 * std::f32::consts::TAU;
                    (c + Vec3::new(a.sin() * r, r * 0.25, a.cos() * r), Vec3::Y, tinted(self.accent, 1.0))
                });
                b.fan(petals);
            }
        }
    }

    /// Leaves on the outside of ellipsoids. Their light follows the shape of the crown.
    fn crown(&self, b: &mut Builder, balls: &[(Vec3, Vec3)], leaves: u32, size: f32) {
        let total: f32 = balls.iter().map(|(_, r)| r.x * r.x).sum();
        let low = balls.iter().map(|(c, r)| c.y - r.y).fold(f32::INFINITY, f32::min);
        let high = balls.iter().map(|(c, r)| c.y + r.y).fold(f32::NEG_INFINITY, f32::max);
        for &(center, radius) in balls {
            for _ in 0..((leaves as f32 * radius.x * radius.x / total) as u32).max(4) {
                let dir = b.direction();
                let depth = 0.62 + 0.38 * b.roll().sqrt();
                let at = center + dir * radius * depth;
                let normal = (dir * 0.8 + Vec3::Y * 0.35 + b.direction() * 0.25).normalize();
                let turn = Quat::from_rotation_arc(Vec3::Y, (dir + b.direction() * 0.7).normalize_or(Vec3::Y))
                    * Quat::from_rotation_y(b.roll() * std::f32::consts::TAU);
                let r = size * (0.7 + 0.6 * b.roll());
                // Darker inside and below, where less light comes.
                let up = ((at.y - low) / (high - low).max(1e-3)).clamp(0.0, 1.0);
                let shade = (0.45 + 0.4 * up + 0.35 * (depth - 0.62) / 0.38) * (0.85 + 0.3 * b.roll());
                let color = tinted(self.color, shade);
                let leaf = [(-1.0, 0.0), (-0.25, 0.55), (0.75, 0.4), (1.1, 0.0), (0.6, -0.5), (-0.35, -0.5)];
                b.fan(leaf.iter().map(|&(x, z)| (at + turn * Vec3::new(x * r, (x * z).abs() * r * 0.3, z * r), normal, color)));
            }
        }
    }

    fn limb(&self, b: &mut Builder, from: Vec3, to: Vec3, r0: f32, r1: f32, sides: usize) {
        let along = Quat::from_rotation_arc(Vec3::Y, (to - from).normalize_or(Vec3::Y));
        let base = b.mesh.vertices.len() as u32;
        for (p, r, shade) in [(from, r0, 0.7), (to, r1, 0.95)] {
            for s in 0..sides {
                let a = s as f32 / sides as f32 * std::f32::consts::TAU;
                let n = along * Vec3::new(a.sin(), 0.0, a.cos());
                b.vertex(p + n * r, n, tinted(self.accent, shade));
            }
        }
        let n = sides as u32;
        for s in 0..n {
            let (a, c) = (base + s, base + (s + 1) % n);
            b.mesh.indices.extend([a, c, c + n, a, c + n, a + n]);
        }
    }

    fn tree(&self, b: &mut Builder, height: f32, detail: f32) {
        let sides = if detail > 0.5 { 7 } else { 4 };
        let fork = height * 0.42;
        self.limb(b, Vec3::ZERO, Vec3::Y * fork, height * 0.032, height * 0.022, sides);
        let mut balls = vec![(Vec3::Y * height * 0.72, Vec3::new(0.23, 0.26, 0.23) * height)];
        let limbs = 5;
        for i in 0..limbs {
            let a = (i as f32 + b.roll() * 0.7) / limbs as f32 * std::f32::consts::TAU;
            let out = Vec3::new(a.sin(), 0.0, a.cos());
            let end = out * height * (0.17 + 0.08 * b.roll()) + Vec3::Y * height * (0.52 + 0.2 * b.roll());
            self.limb(b, Vec3::Y * fork * 0.97, end, height * 0.015, height * 0.006, sides.min(4));
            let r = height * (0.13 + 0.05 * b.roll());
            balls.push((end, Vec3::new(r, r * 0.85, r)));
        }
        self.limb(b, Vec3::Y * fork * 0.97, Vec3::Y * height * 0.75, height * 0.02, height * 0.006, sides.min(5));
        self.crown(b, &balls, (1900.0 * detail) as u32, height * 0.026 / detail.sqrt());
    }

    fn pine(&self, b: &mut Builder, height: f32, detail: f32) {
        self.limb(b, Vec3::ZERO, Vec3::Y * height * 0.96, height * 0.022, height * 0.003, if detail > 0.5 { 6 } else { 4 });
        let rows = ((26.0 * detail.sqrt()) as u32).max(6);
        let twigs = ((17.0 * detail.sqrt()) as u32).max(5);
        let wide = 1.0 / detail.sqrt();
        for row in 0..rows {
            let t = row as f32 / rows as f32;
            let y = height * (0.13 + 0.85 * t);
            let reach = height * 0.21 * (1.0 - t).powf(0.85) + height * 0.012;
            for k in 0..twigs {
                let a = (k as f32 + b.roll()) / twigs as f32 * std::f32::consts::TAU + row as f32 * 2.4;
                let out = Vec3::new(a.sin(), 0.0, a.cos());
                let side = Vec3::new(out.z, 0.0, -out.x);
                let r = reach * (0.75 + 0.35 * b.roll());
                let w = (height * 0.022 + r * 0.13) * wide.min(2.5);
                let droop = r * (0.25 + 0.25 * b.roll());
                let root = Vec3::Y * y;
                let tip = root + out * r - Vec3::Y * droop;
                let mid = root + out * r * 0.55 - Vec3::Y * droop * 0.3;
                let normal = (out * 0.65 + Vec3::Y * 0.75).normalize();
                let shade = (0.7 + 0.4 * t) * (0.8 + 0.35 * b.roll());
                let (dark, light) = (tinted(self.color, shade * 0.45), tinted(self.color, shade * 1.15));
                b.fan(
                    [(root, normal, dark), (mid + side * w, normal, light), (tip, normal, light), (mid - side * w, normal, light)]
                        .into_iter(),
                );
            }
        }
    }
}

fn tinted(color: Color, shade: f32) -> [f32; 4] {
    let [r, g, b, _] = color.to_linear();
    [r * shade, g * shade, b * shade, 1.0]
}

struct Builder {
    mesh: MeshData,
    seed: u32,
    count: u32,
}

impl Builder {
    fn roll(&mut self) -> f32 {
        self.count += 1;
        crate::instances::hash(self.seed, self.count, 0x7a) as f32 / u32::MAX as f32
    }

    fn direction(&mut self) -> Vec3 {
        let (y, a) = (self.roll() * 2.0 - 1.0, self.roll() * std::f32::consts::TAU);
        let r = (1.0 - y * y).max(0.0).sqrt();
        Vec3::new(a.sin() * r, y, a.cos() * r)
    }

    fn vertex(&mut self, p: Vec3, n: Vec3, color: [f32; 4]) {
        self.mesh.vertices.push(Vertex { color, ..Vertex::new(p, n, [0.5, 0.5]) });
    }

    fn fan(&mut self, corners: impl Iterator<Item = (Vec3, Vec3, [f32; 4])>) {
        let base = self.mesh.vertices.len() as u32;
        for (p, n, c) in corners {
            self.vertex(p, n, c);
        }
        for i in base + 1..(self.mesh.vertices.len() as u32).saturating_sub(1) {
            self.mesh.indices.extend([base, i, i + 1]);
        }
    }
}

impl World {
    /// Adds a plant with its levels of detail and a material that bends in the wind.
    pub fn spawn_plant(&mut self, plant: &Plant) -> ObjectId {
        let mesh = self.assets.add_mesh(plant.mesh());
        let mut material = Material::color(Color::WHITE).with_double_sided(true).with_wind(plant.kind.wind());
        material.cast_shadow = !matches!(plant.kind, PlantKind::Grass | PlantKind::Flowers);
        let id = self.spawn(mesh, material);
        let height = plant.height.max(0.01);
        let levels: &[(f32, f32)] = match plant.kind {
            PlantKind::Grass | PlantKind::Flowers => &[(18.0, 0.4), (45.0, 0.15)],
            PlantKind::Bush => &[(14.0, 0.4), (30.0, 0.15)],
            PlantKind::Tree | PlantKind::Pine => &[(5.0, 0.4), (11.0, 0.15)],
        };
        let mut lod: Vec<(f32, MeshId)> = levels
            .iter()
            .map(|&(far, detail)| (far * height, self.assets.add_mesh(Plant { detail: plant.detail * detail, ..*plant }.mesh())))
            .collect();
        if let Some(far) = match plant.kind {
            PlantKind::Bush => Some(60.0),
            PlantKind::Tree | PlantKind::Pine => Some(22.0),
            _ => None,
        } && let Some(card) = self.add_impostor(id, 8, 192)
        {
            lod.push((far * height, card));
        }
        self.scene[id].lod = lod;
        id
    }
}

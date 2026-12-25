//! What pushes particles around besides gravity and drag.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Affine3A, UVec3, Vec3, Vec3A};
use spark_reflect::ReflectEnum;

/// A push on the particles of an emitter. Places and axes are in the space of its object.
#[derive(Clone, Debug, PartialEq, ReflectEnum)]
pub enum Force {
    /// Towards a point.
    #[reflect(name = "pull")]
    Pull {
        at: Vec3,
        /// Acceleration at the point; below 0 it pushes away.
        #[reflect(unit = "m/s2", default = 5.0)]
        strength: f32,
        /// How far it reaches, fading out; 0 = everywhere alike.
        #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m")]
        radius: f32,
    },
    /// Around an axis.
    #[reflect(name = "vortex")]
    Vortex {
        at: Vec3,
        #[reflect(default = Vec3::Y)]
        axis: Vec3,
        /// Acceleration around the axis; below 0 it turns the other way.
        #[reflect(unit = "m/s2", default = 5.0)]
        strength: f32,
        /// Acceleration towards the axis, which keeps the particles from flying out.
        #[reflect(unit = "m/s2", default = 5.0)]
        inward: f32,
        /// How far it reaches, fading out; 0 = everywhere alike.
        #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m")]
        radius: f32,
    },
    /// Eddies that neither gather nor scatter the particles.
    #[reflect(name = "turbulence")]
    Turbulence {
        #[reflect(unit = "m/s2", default = 2.0)]
        strength: f32,
        /// Size of the eddies.
        #[reflect(range = 0.01..=f32::MAX, clamp, unit = "m", default = 1.0)]
        size: f32,
        /// How fast they change.
        #[reflect(default = 0.5)]
        speed: f32,
    },
    /// The wind of the scene (`graphics.wind`).
    #[reflect(name = "wind")]
    Wind {
        /// How firmly the wind holds the particles: 1 = they reach its speed in about a second.
        #[reflect(default = 1.0)]
        strength: f32,
    },
    /// A field of vectors from an `.fga` file.
    #[reflect(name = "field")]
    Field {
        /// Project path of the file.
        file: String,
        /// Size of the box it fills around the object; 0 = the size the file gives.
        size: Vec3,
        #[reflect(default = 5.0)]
        strength: f32,
    },
}

impl Default for Force {
    fn default() -> Self {
        Self::Turbulence { strength: 2.0, size: 1.0, speed: 0.5 }
    }
}

/// Metres per second of a wind of length 1, which bends a plant by one metre per metre.
const WIND_SPEED: f32 = 10.0;

/// Vectors on a grid, as Unreal, Houdini and others export them.
#[derive(Debug)]
pub struct VectorField {
    size: UVec3,
    min: Vec3,
    max: Vec3,
    vectors: Vec<Vec3>,
}

impl VectorField {
    const MAX_VECTORS: usize = 128 * 128 * 128;

    /// `x, y, z` counts, the lower and the upper corner, then the vectors with x running fastest.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut numbers = text.split(|c: char| c == ',' || c.is_whitespace()).filter(|t| !t.is_empty()).map(|t| {
            t.parse::<f32>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or_else(|| format!("'{}' is not a number", t.chars().take(20).collect::<String>()))
        });
        let mut vector = || -> Result<Vec3, String> {
            let mut next = || numbers.next().unwrap_or_else(|| Err("the file ends too early".into()));
            Ok(Vec3::new(next()?, next()?, next()?))
        };
        let counts = vector()?;
        if counts.min_element() < 1.0 || counts != counts.floor() || counts.x * counts.y * counts.z > Self::MAX_VECTORS as f32 {
            return Err(format!("a field of {counts} vectors: each side is at least 1, all together at most {}", Self::MAX_VECTORS));
        }
        let (size, min, max) = (counts.as_uvec3(), vector()?, vector()?);
        if (max - min).min_element() <= 0.0 {
            return Err("the box of the field is empty".into());
        }
        let vectors = (0..size.element_product()).map(|_| vector()).collect::<Result<_, _>>()?;
        Ok(Self { size, min, max, vectors })
    }

    /// The vector at a place of the box, 0..1 on every axis; nothing outside.
    fn at(&self, p: Vec3) -> Vec3 {
        if p.min_element() < 0.0 || p.max_element() > 1.0 {
            return Vec3::ZERO;
        }
        let last = self.size - 1;
        let p = p * last.as_vec3();
        let (a, k) = (p.as_uvec3().min(last), p.fract());
        let b = (a + 1).min(last);
        let v = |x: u32, y: u32, z: u32| self.vectors[((z * self.size.y + y) * self.size.x + x) as usize];
        let row = |y, z| v(a.x, y, z).lerp(v(b.x, y, z), k.x);
        let plane = |z| row(a.y, z).lerp(row(b.y, z), k.y);
        plane(a.z).lerp(plane(b.z), k.z)
    }
}

/// Fields that were read, by path; `None` for one that could not be.
#[derive(Debug, Default)]
pub(super) struct Fields(HashMap<String, Option<Arc<VectorField>>>);

impl Fields {
    fn get(&mut self, path: &str, assets: &crate::assets::Assets) -> Option<Arc<VectorField>> {
        if let Some(known) = self.0.get(path) {
            return known.clone();
        }
        let read = assets.resolve(path).and_then(|full| crate::vfs::read_string(&full));
        let field = match read.and_then(|text| VectorField::parse(&text)) {
            Ok(field) => Some(Arc::new(field)),
            Err(e) => {
                log::error!("particles: the vector field {path}: {e}");
                None
            }
        };
        self.0.insert(path.to_string(), field.clone());
        field
    }
}

/// A force where the particles of one emitter are simulated, for one step.
enum Ready {
    Pull { at: Vec3, strength: f32, radius: f32 },
    Vortex { at: Vec3, axis: Vec3, strength: f32, inward: f32, radius: f32 },
    Turbulence { strength: f32, scale: f32, phases: [Vec3; 3] },
    Wind { velocity: Vec3, strength: f32 },
    Field { field: Arc<VectorField>, into: Affine3A, out: Affine3A, strength: f32 },
}

pub(super) struct Forces(Vec<Ready>);

impl Forces {
    /// `place` is the object; particles that move with it are simulated in its space. Eddies stay where they are on the
    /// map when the `origin` of the world moves.
    pub(super) fn new(
        forces: &[Force],
        (place, local): (&Affine3A, bool),
        wind: glam::Vec2,
        (time, origin): (f64, Vec3),
        assets: &crate::assets::Assets,
        fields: &mut Fields,
    ) -> Self {
        let space = if local { Affine3A::IDENTITY } else { *place };
        let ready = forces.iter().filter_map(|f| {
            Some(match *f {
                Force::Pull { at, strength, radius } => Ready::Pull { at: space.transform_point3(at), strength, radius },
                Force::Vortex { at, axis, strength, inward, radius } => Ready::Vortex {
                    at: space.transform_point3(at),
                    axis: space.transform_vector3(axis).normalize_or(Vec3::Y),
                    strength,
                    inward,
                    radius,
                },
                Force::Turbulence { strength, size, speed } => {
                    let scale = size.max(0.01).recip();
                    let still = if local { Vec3::ZERO } else { origin * scale };
                    Ready::Turbulence { strength, scale, phases: phases(still, time * f64::from(speed)) }
                }
                Force::Wind { strength } => {
                    let wind = Vec3::new(wind.x, 0.0, wind.y) * WIND_SPEED;
                    Ready::Wind { velocity: if local { place.inverse().transform_vector3(wind) } else { wind }, strength }
                }
                Force::Field { ref file, size, strength } => {
                    let field = fields.get(file, assets)?;
                    let given = field.max - field.min;
                    let (min, size) = if size.min_element() > 0.0 { (size * -0.5, size) } else { (field.min, given) };
                    let bounds = Affine3A::from_scale_rotation_translation(size, glam::Quat::IDENTITY, min);
                    let rigid = Affine3A { matrix3: space.matrix3, translation: Vec3A::ZERO };
                    Ready::Field { field, into: (space * bounds).inverse(), out: rigid, strength }
                }
            })
        });
        Self(ready.collect())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn at(&self, p: Vec3, v: Vec3) -> Vec3 {
        let fade = |d: f32, radius: f32| if radius <= 0.0 { 1.0 } else { (1.0 - d / radius).max(0.0) };
        let mut sum = Vec3::ZERO;
        for f in &self.0 {
            sum += match *f {
                Ready::Pull { at, strength, radius } => {
                    let way = at - p;
                    let d = way.length();
                    // Weaker within a hand's breadth: nothing is shot out of the middle.
                    way / d.max(0.1) * strength * fade(d, radius)
                }
                Ready::Vortex { at, axis, strength, inward, radius } => {
                    let from = p - at;
                    let out = from - axis * from.dot(axis);
                    let d = out.length();
                    let out = out / d.max(0.1);
                    (axis.cross(out) * strength - out * inward) * fade(d, radius)
                }
                Ready::Turbulence { strength, scale, ref phases } => eddies(p * scale, phases) * strength,
                Ready::Wind { velocity, strength } => (velocity - v) * strength,
                Ready::Field { ref field, ref into, ref out, strength } => {
                    out.transform_vector3(field.at(into.transform_point3(p))) * strength
                }
            };
        }
        sum
    }
}

const TURNS: [glam::Mat3; 3] = [
    glam::Mat3::from_cols_array(&[0.36, 0.48, -0.8, -0.8, 0.6, 0.0, 0.48, 0.64, 0.6]),
    glam::Mat3::from_cols_array(&[0.6, 0.0, 0.8, 0.64, 0.6, -0.48, -0.48, 0.8, 0.36]),
    glam::Mat3::from_cols_array(&[0.8, -0.36, 0.48, 0.6, 0.48, -0.64, 0.0, 0.8, 0.6]),
];
/// Waves per eddy and share of each layer.
const LAYERS: [(f32, f32); 3] = [(3.13, 0.4), (6.064, 0.22), (11.7, 0.121)];

/// Where in its waves each layer is at a point, for a time.
fn phases(at: Vec3, time: f64) -> [Vec3; 3] {
    let mut out = [Vec3::ZERO; 3];
    for (i, (out, (turn, (waves, _)))) in out.iter_mut().zip(TURNS.iter().zip(LAYERS)).enumerate() {
        let along = [turn.x_axis, turn.y_axis, turn.z_axis].map(|axis| axis.as_dvec3().dot(at.as_dvec3()));
        let phase = along.map(|d| ((d * f64::from(waves) + time * (1.0 + i as f64 * 0.6)) % std::f64::consts::TAU) as f32);
        *out = Vec3::from_array(phase) + Vec3::new(1.7, 4.1, 2.9) * i as f32;
    }
    out
}

/// A flow without sources: three turned layers of the Arnold-Beltrami-Childress flow, each finer than the last.
fn eddies(p: Vec3, phases: &[Vec3; 3]) -> Vec3 {
    let mut sum = Vec3::ZERO;
    for ((turn, (waves, share)), phase) in TURNS.iter().zip(LAYERS).zip(phases) {
        let q = Vec3::new(turn.x_axis.dot(p), turn.y_axis.dot(p), turn.z_axis.dot(p)) * waves + *phase;
        let (s, c) = (Vec3::new(q.x.sin(), q.y.sin(), q.z.sin()), Vec3::new(q.x.cos(), q.y.cos(), q.z.cos()));
        sum += *turn * Vec3::new(s.z + c.y, s.x + c.z, s.y + c.x) * share;
    }
    sum
}

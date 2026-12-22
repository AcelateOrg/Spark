//! Boxes that change the picture where they stand: post effect zones and local fog.
//!
//! A [`PostZone`] replaces some built-in post effects while the camera is inside it and fades over [`PostZone::blend`]
//! metres around it: a cold cellar, a dusty desert, the view under water. A [`FogZone`] is a cloud of fog of its own
//! color, seen from outside and from inside. Both live in the world, like decals: a game adds them while it runs.

use glam::{Affine3A, Quat, Vec3, Vec4};

use crate::Color;
use crate::render::{
    AutoExposure, Bloom, ChromaticAberration, ColorGrading, DepthOfField, FilmGrain, LensFlare, Lut, MotionBlur, PostProcessing, Ssao,
    Vignette,
};

/// The most fog zones drawn at once; the closest to the camera win.
pub const MAX_FOG_ZONES: usize = 64;

/// A list of things scripts add and remove by id, oldest first.
#[derive(Clone, Debug)]
pub struct Zones<T> {
    list: Vec<(u64, T)>,
    next: u64,
}

impl<T> Default for Zones<T> {
    fn default() -> Self {
        Self { list: Vec::new(), next: 0 }
    }
}

impl<T> Zones<T> {
    pub fn add(&mut self, zone: T) -> u64 {
        self.next += 1;
        self.list.push((self.next, zone));
        self.next
    }

    /// `false` when it is already gone.
    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.list.len();
        self.list.retain(|(i, _)| *i != id);
        self.list.len() != before
    }

    pub fn get(&self, id: u64) -> Option<&T> {
        self.list.iter().find(|(i, _)| *i == id).map(|(_, z)| z)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut T> {
        self.list.iter_mut().find(|(i, _)| *i == id).map(|(_, z)| z)
    }

    pub fn clear(&mut self) {
        self.list.clear();
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// With their ids, oldest first.
    pub fn entries(&self) -> impl Iterator<Item = (u64, &T)> {
        self.list.iter().map(|(id, z)| (*id, z))
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.list.iter().map(|(_, z)| z)
    }

    pub(crate) fn for_each(&mut self, mut f: impl FnMut(&mut T)) {
        self.list.iter_mut().for_each(|(_, z)| f(z));
    }
}

/// Post effects of a place.
#[derive(Clone, Debug, PartialEq)]
pub struct PostZone {
    pub position: Vec3,
    pub rotation: Quat,
    /// Side lengths of the box (m); `None` = everywhere.
    pub size: Option<Vec3>,
    /// How far around the box the effects fade in (m).
    pub blend: f32,
    /// Zones are applied from the lowest to the highest: the last one wins where they overlap.
    pub priority: f32,
    /// 0 = the zone does nothing, 1 = its effects in full.
    pub weight: f32,
    /// The effects the zone sets; one that is `None` stays as it is outside.
    pub effects: PostProcessing,
}

impl Default for PostZone {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            size: None,
            blend: 1.0,
            priority: 0.0,
            weight: 1.0,
            effects: PostProcessing::default(),
        }
    }
}

impl PostZone {
    /// How much of the zone a camera at `eye` sees, 0..1.
    pub fn amount(&self, eye: Vec3) -> f32 {
        let inside = match self.size {
            None => 1.0,
            Some(size) => {
                let local = self.rotation.inverse() * (eye - self.position);
                let outside = (local.abs() - size.abs() * 0.5).max(Vec3::ZERO).length();
                if outside <= 0.0 { 1.0 } else { 1.0 - (outside / self.blend.max(1e-3)).min(1.0) }
            }
        };
        inside * self.weight.clamp(0.0, 1.0)
    }
}

/// Settings of one effect that can fade into others.
trait Fade: Clone {
    /// The same settings with no visible effect.
    fn off(&self) -> Self;
    /// `self` at 0, `to` at 1.
    fn fade(&self, to: &Self, t: f32) -> Self;
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| mix(a[i], b[i], t))
}

fn mix_color(a: Color, b: Color, t: f32) -> Color {
    let (a, b) = (Vec4::new(a.r, a.g, a.b, a.a), Vec4::new(b.r, b.g, b.b, b.a));
    let c = a.lerp(b, t);
    Color { r: c.x, g: c.y, b: c.z, a: c.w }
}

/// `off` sets the listed fields; the numbers fade, the rest is taken from the closer side.
macro_rules! fade {
    ($ty:ident, off { $($o:ident = $v:expr),* $(,)? }, num { $($n:ident),* $(,)? }, vec { $($w:ident),* $(,)? }, col { $($c:ident),* $(,)? }) => {
        impl Fade for $ty {
            #[allow(clippy::needless_update)]
            fn off(&self) -> Self {
                Self { $($o: $v,)* ..self.clone() }
            }
            #[allow(clippy::needless_update)]
            fn fade(&self, to: &Self, t: f32) -> Self {
                Self {
                    $($n: mix(self.$n, to.$n, t),)*
                    $($w: mix3(self.$w, to.$w, t),)*
                    $($c: mix_color(self.$c, to.$c, t),)*
                    ..if t < 0.5 { self.clone() } else { to.clone() }
                }
            }
        }
    };
}

fade!(Bloom, off { strength = 0.0 }, num { threshold, knee, strength, radius }, vec {}, col {});
fade!(AutoExposure, off { min_ev = 0.0, max_ev = 0.0 }, num { min_ev, max_ev, speed_up, speed_down, compensation }, vec {}, col {});
fade!(Ssao, off { strength = 0.0 }, num { radius, strength, bias }, vec {}, col {});
fade!(MotionBlur, off { strength = 0.0 }, num { strength }, vec {}, col {});
fade!(DepthOfField, off { aperture = 0.0 }, num { focus, aperture, focal_range }, vec {}, col {});
fade!(Vignette, off { strength = 0.0 }, num { strength, inner, outer }, vec {}, col { color });
fade!(FilmGrain, off { strength = 0.0 }, num { strength, size }, vec {}, col {});
fade!(ChromaticAberration, off { amount = 0.0 }, num { amount }, vec {}, col {});
fade!(LensFlare, off { strength = 0.0 }, num { strength, threshold, spacing, halo, dispersion }, vec {}, col { tint });

impl Fade for ColorGrading {
    fn off(&self) -> Self {
        Self::default()
    }

    fn fade(&self, to: &Self, t: f32) -> Self {
        Self {
            exposure: mix(self.exposure, to.exposure, t),
            contrast: mix(self.contrast, to.contrast, t),
            saturation: mix(self.saturation, to.saturation, t),
            temperature: mix(self.temperature, to.temperature, t),
            tint: mix(self.tint, to.tint, t),
            lift: mix3(self.lift, to.lift, t),
            gamma: mix3(self.gamma, to.gamma, t),
            gain: mix3(self.gain, to.gain, t),
        }
    }
}

impl Fade for Lut {
    fn off(&self) -> Self {
        Self { strength: 0.0, ..*self }
    }

    fn fade(&self, to: &Self, t: f32) -> Self {
        if self.texture == to.texture {
            return Self { strength: mix(self.strength, to.strength, t), ..*to };
        }
        // Two tables cannot be mixed: the first one fades out, then the second one in.
        if t < 0.5 {
            Self { strength: self.strength * (1.0 - t * 2.0), ..*self }
        } else {
            Self { strength: to.strength * (t * 2.0 - 1.0), ..*to }
        }
    }
}

fn fade_into<T: Fade>(base: &mut Option<T>, zone: &Option<T>, t: f32) {
    let Some(zone) = zone else { return };
    let from = base.clone().unwrap_or_else(|| zone.off());
    *base = Some(from.fade(zone, t));
}

/// The post effects a camera at `eye` sees: the game's own with the zones over them.
pub fn effects_at(base: &PostProcessing, zones: &Zones<PostZone>, eye: Vec3) -> PostProcessing {
    let mut out = base.clone();
    let mut near: Vec<(&PostZone, f32)> = zones.iter().map(|z| (z, z.amount(eye))).filter(|(_, t)| *t > 0.0).collect();
    near.sort_by(|a, b| a.0.priority.total_cmp(&b.0.priority));
    for (zone, t) in near {
        let e = &zone.effects;
        fade_into(&mut out.bloom, &e.bloom, t);
        fade_into(&mut out.auto_exposure, &e.auto_exposure, t);
        fade_into(&mut out.ssao, &e.ssao, t);
        fade_into(&mut out.motion_blur, &e.motion_blur, t);
        fade_into(&mut out.dof, &e.dof, t);
        fade_into(&mut out.color_grading, &e.color_grading, t);
        fade_into(&mut out.chromatic_aberration, &e.chromatic_aberration, t);
        fade_into(&mut out.film_grain, &e.film_grain, t);
        fade_into(&mut out.vignette, &e.vignette, t);
        fade_into(&mut out.lut, &e.lut, t);
        fade_into(&mut out.lens_flare, &e.lens_flare, t);
    }
    out
}

/// A cloud of fog.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogZone {
    pub position: Vec3,
    pub rotation: Quat,
    /// Side lengths of the box, or the diameters of the ellipsoid (m).
    pub size: Vec3,
    /// An ellipsoid instead of a box.
    pub round: bool,
    pub color: Color,
    /// How much one metre of it hides (0.1 = half of the view after 7 m).
    pub density: f32,
    /// 0 = the same density up to the border, 1 = thinning out from the middle.
    pub softness: f32,
    /// How fast it thins out with height above its bottom, per metre (0 = not).
    pub falloff: f32,
}

impl Default for FogZone {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            size: Vec3::splat(10.0),
            round: false,
            color: Color::WHITE,
            density: 0.1,
            softness: 1.0,
            falloff: 0.0,
        }
    }
}

impl FogZone {
    /// World to a box from -1 to 1 on each axis.
    pub fn unit_from_world(&self) -> Affine3A {
        let half = (self.size.abs() * 0.5).max(Vec3::splat(1e-3));
        Affine3A::from_scale_rotation_translation(half, self.rotation, self.position).inverse()
    }

    /// Distance from `eye` to its border (0 inside).
    pub fn distance(&self, eye: Vec3) -> f32 {
        let local = self.rotation.inverse() * (eye - self.position);
        (local.abs() - self.size.abs() * 0.5).max(Vec3::ZERO).length()
    }
}

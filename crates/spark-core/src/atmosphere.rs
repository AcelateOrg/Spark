//! A physically based sky: single Rayleigh and Mie scattering through an Earth-like atmosphere, lit by the scene sun.
//!
//! The sky is baked on the CPU into the six faces of a cubemap ([`sky_faces`]). The renderer then draws it, and the
//! image-based lighting prefilters it, exactly like a painted cubemap: one model, no second copy of the scattering math
//! in a shader. Baking is deterministic and takes a few milliseconds at the default face size; a game that moves the
//! sun calls `sky { atmosphere = true }` again (the cube is rebuilt from the new sun).
//!
//! Model: a planet of radius [`PLANET_RADIUS`] with an atmosphere [`ATMOSPHERE_HEIGHT`] thick, Rayleigh and Mie
//! densities falling off exponentially with altitude, a Cornette-Shanks Mie phase, and optical depth to the sun taken
//! along the light ray. The camera sits [`EYE_ALTITUDE`] above the ground. Below the horizon the ground is a dark,
//! sun-lit albedo, so reflections of the lower hemisphere are not black.

use glam::{Vec2, Vec3};

use crate::assets::ImageData;

/// Earth radius in meters.
const PLANET_RADIUS: f32 = 6_360_000.0;
/// Thickness of the scattering atmosphere in meters.
const ATMOSPHERE_HEIGHT: f32 = 60_000.0;
/// Height of the viewer above the ground in meters (a person standing on a hill).
const EYE_ALTITUDE: f32 = 100.0;
/// Rayleigh scattering at sea level for red, green and blue (per meter): why the sky is blue.
const RAYLEIGH: Vec3 = Vec3::new(5.802e-6, 13.558e-6, 33.1e-6);
/// Altitude in meters over which the Rayleigh density falls by e.
const RAYLEIGH_SCALE: f32 = 8_000.0;
/// Mie (aerosol) scattering at sea level per meter for turbidity 1; a hazier sky multiplies it.
const MIE: f32 = 3.996e-6;
/// Altitude in meters over which the aerosol density falls by e.
const MIE_SCALE: f32 = 1_200.0;
/// Mie extinction is scattering plus a little absorption.
const MIE_EXTINCTION_RATIO: f32 = 1.11;
/// Forward scattering of aerosols: the bright halo around the sun.
const MIE_G: f32 = 0.8;
/// Samples along a view ray, and along each ray towards the sun.
const VIEW_STEPS: usize = 16;
const LIGHT_STEPS: usize = 6;
/// Ground albedo seen below the horizon.
const GROUND_ALBEDO: Vec3 = Vec3::new(0.12, 0.11, 0.10);
/// Angular radius of the sun disk in radians (the real sun is 0.0047; a little larger reads better on screen).
const SUN_DISK: f32 = 0.009;
/// Face size of the baked cube: enough for a smooth sky, small enough to bake in milliseconds.
pub const DEFAULT_FACE_SIZE: u32 = 64;
/// Small celestial features need more texels than the low-frequency scattering beneath them.
const NIGHT_FACE_SIZE: u32 = 256;

/// How the atmosphere looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Atmosphere {
    /// Haze: 1 is a clear day, 2-3 is hazy, 10 is a thick smog. Multiplies the aerosol density.
    pub turbidity: f32,
    /// Brightness of the baked sky before the 8-bit cube is written; 1 maps a clear noon zenith to about 0.5.
    pub exposure: f32,
    /// Draw the sun disk into the sky.
    pub sun_disk: bool,
}

impl Default for Atmosphere {
    fn default() -> Self {
        Self { turbidity: 1.0, exposure: 1.0, sun_disk: true }
    }
}

/// Optional sky layers. Kept separate so existing Rust `Atmosphere` literals and clear-sky bakes stay unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SkyDetails {
    /// Cloud coverage, from 0 (clear) to 1 (overcast).
    pub clouds: f32,
    /// Brightness of the night stars, 0..1.
    pub stars: f32,
    /// A moon opposite the sun, with a cool skylight fill after sunset.
    pub moon: bool,
}

fn ramp(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// Use a direction-space lattice, not face coordinates or game time. Adjacent cube faces must agree
// at the seams, and a rebake for a moving sun must not reshuffle the stars or cloud shapes.
fn sky_hash(x: i32, y: i32, z: i32) -> f32 {
    let key = (x as u32).wrapping_mul(0x9e37_79b9) ^ (y as u32).wrapping_mul(0x85eb_ca6b) ^ (z as u32).wrapping_mul(0xc2b2_ae35);
    let state = key.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277_803_737);
    ((word >> 22) ^ word) as f32 / u32::MAX as f32
}

fn cloud_noise(p: Vec2) -> f32 {
    let base = p.floor();
    let [x, y] = base.as_ivec2().to_array();
    let f = p - base;
    let row = |j| {
        let a = sky_hash(x, j, 17);
        a + (sky_hash(x + 1, j, 17) - a) * ramp(f.x)
    };
    let a = row(y);
    a + (row(y + 1) - a) * ramp(f.y)
}

impl SkyDetails {
    /// Overlay the same linear radiance on the background, diffuse IBL and reflection source.
    fn radiance(self, view: Vec3, sun: Vec3, mut sky: Vec3, exposure: f32) -> Vec3 {
        let dusk = ramp((-sun.y - 0.015) / 0.17);
        if dusk > 0.0 && self.moon {
            // A disc alone contributes almost nothing to irradiance. Scatter a cool fill through the
            // atmosphere, brightest at the horizon, with a much weaker return from the ground.
            let horizon = Vec3::new(0.13, 0.17, 0.26);
            let pole = if view.y > 0.0 { Vec3::new(0.031, 0.049, 0.107) } else { Vec3::new(0.017, 0.025, 0.044) };
            let height = if view.y > 0.0 { view.y * 1.7 } else { -view.y * 6.0 };
            sky += horizon.lerp(pole, ramp(height)) * (dusk * exposure);
        }
        if view.y <= 0.0 {
            return sky;
        }
        let horizon = ramp(view.y / 0.13);
        let night = dusk * horizon;
        if night > 0.0 && self.stars > 0.0 {
            let p = view * 45.0;
            let cell = p.round();
            let [x, y, z] = cell.as_ivec3().to_array();
            let seed = sky_hash(x, y, z);
            if seed > 0.975 {
                let brightness = (seed - 0.975) * 40.0;
                let falloff = ramp(1.0 - (p - cell).length_squared() / 0.16);
                let tint = Vec3::new(0.65, 0.8, 1.0).lerp(Vec3::new(1.0, 0.88, 0.72), sky_hash(z, x, y));
                sky += tint * (night * self.stars.clamp(0.0, 1.0) * exposure * brightness * falloff);
            }
        }
        if night > 0.0 && self.moon {
            // A soft edge about one texel wide and a much broader halo around the disc.
            let d2 = (view + sun).length_squared();
            let disk = 1.0 - ramp((d2 - 0.0009) / 0.00065);
            let glow = 0.16 / (1.0 + 105.0 * d2);
            sky += Vec3::new(0.77, 0.86, 1.0) * ((disk + glow) * night * exposure);
        }
        if self.clouds > 0.0 {
            // A shallow curved layer: the horizon fades to clear air instead of stretching an infinite sheet.
            let mut p = Vec2::new(view.x, view.z) * (2.1 / (view.y + 0.24)) + Vec2::new(6.7, -3.2);
            let mut density = 0.0;
            for weight in [0.55, 0.27, 0.13, 0.05] {
                density += weight * cloud_noise(p);
                p = Vec2::new(1.6 * p.x - 1.2 * p.y, 1.2 * p.x + 1.6 * p.y) + Vec2::splat(1.7);
            }
            let coverage = self.clouds.clamp(0.0, 1.0);
            let thickness = ramp((density + coverage - 0.86) / 0.28);
            let daylight = ramp((sun.y + 0.12) / 0.35);
            let warm = Vec3::new(1.0, 0.47, 0.25).lerp(Vec3::new(0.94, 0.97, 1.0), ramp(sun.y / 0.32));
            let rim = view.dot(sun).max(0.0).powi(10) * (1.0 - thickness);
            let lit = warm * (daylight * (0.95 - 0.48 * density + rim)) + Vec3::new(0.006, 0.009, 0.017);
            sky = sky.lerp(lit * exposure, horizon * thickness * ramp(coverage * 8.0));
        }
        sky
    }
}

/// Distance along `dir` from `origin` to where a sphere of `radius` around the planet centre is left, if it is hit.
fn sphere_exit(origin: Vec3, dir: Vec3, radius: f32) -> Option<f32> {
    let b = origin.dot(dir);
    let c = origin.length_squared() - radius * radius;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let s = disc.sqrt();
    let far = -b + s;
    (far > 0.0).then_some(far)
}

/// Distance to the ground along `dir`, when the ray hits it.
fn ground_hit(origin: Vec3, dir: Vec3) -> Option<f32> {
    let b = origin.dot(dir);
    let c = origin.length_squared() - PLANET_RADIUS * PLANET_RADIUS;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let near = -b - disc.sqrt();
    (near > 0.0).then_some(near)
}

/// Rayleigh and Mie densities (relative to sea level) at a point.
fn density(p: Vec3) -> (f32, f32) {
    let h = (p.length() - PLANET_RADIUS).max(0.0);
    ((-h / RAYLEIGH_SCALE).exp(), (-h / MIE_SCALE).exp())
}

/// Transmittance from `p` towards the sun, or zero when the planet is in the way.
fn sun_transmittance(p: Vec3, to_sun: Vec3, mie: f32) -> Vec3 {
    if ground_hit(p, to_sun).is_some() {
        return Vec3::ZERO;
    }
    let Some(len) = sphere_exit(p, to_sun, PLANET_RADIUS + ATMOSPHERE_HEIGHT) else { return Vec3::ONE };
    let step = len / LIGHT_STEPS as f32;
    let (mut r, mut m) = (0.0, 0.0);
    for i in 0..LIGHT_STEPS {
        let (dr, dm) = density(p + to_sun * (step * (i as f32 + 0.5)));
        r += dr * step;
        m += dm * step;
    }
    let tau = RAYLEIGH * r + Vec3::splat(mie * MIE_EXTINCTION_RATIO * m);
    Vec3::new((-tau.x).exp(), (-tau.y).exp(), (-tau.z).exp())
}

/// Linear radiance of the sky seen along `view` (unit vector, Y up) with the sun at `to_sun` (unit vector towards it).
pub fn sky_radiance(view: Vec3, to_sun: Vec3, atmosphere: &Atmosphere) -> Vec3 {
    let mie = MIE * atmosphere.turbidity.clamp(0.1, 50.0);
    let origin = Vec3::new(0.0, PLANET_RADIUS + EYE_ALTITUDE, 0.0);
    let ground = ground_hit(origin, view);
    let Some(top) = sphere_exit(origin, view, PLANET_RADIUS + ATMOSPHERE_HEIGHT) else { return Vec3::ZERO };
    let len = ground.unwrap_or(top);
    let step = len / VIEW_STEPS as f32;
    let cos = view.dot(to_sun);
    let rayleigh_phase = 3.0 / (16.0 * std::f32::consts::PI) * (1.0 + cos * cos);
    let g2 = MIE_G * MIE_G;
    let mie_phase = 3.0 / (8.0 * std::f32::consts::PI) * ((1.0 - g2) * (1.0 + cos * cos))
        / ((2.0 + g2) * (1.0 + g2 - 2.0 * MIE_G * cos).max(1e-4).powf(1.5));
    let (mut depth_r, mut depth_m) = (0.0, 0.0);
    let (mut sum_r, mut sum_m) = (Vec3::ZERO, Vec3::ZERO);
    for i in 0..VIEW_STEPS {
        let p = origin + view * (step * (i as f32 + 0.5));
        let (dr, dm) = density(p);
        depth_r += dr * step;
        depth_m += dm * step;
        let tau = RAYLEIGH * depth_r + Vec3::splat(mie * MIE_EXTINCTION_RATIO * depth_m);
        let view_t = Vec3::new((-tau.x).exp(), (-tau.y).exp(), (-tau.z).exp());
        let light = sun_transmittance(p, to_sun, mie) * view_t;
        sum_r += light * dr * step;
        sum_m += light * dm * step;
    }
    let mut c = sum_r * RAYLEIGH * rayleigh_phase + sum_m * mie * mie_phase;
    let tau = RAYLEIGH * depth_r + Vec3::splat(mie * MIE_EXTINCTION_RATIO * depth_m);
    let view_t = Vec3::new((-tau.x).exp(), (-tau.y).exp(), (-tau.z).exp());
    if let Some(d) = ground {
        // The ground seen through the air, lit by the sun that reaches it.
        let p = origin + view * d;
        let lit = sun_transmittance(p, to_sun, mie) * (to_sun.dot(p.normalize()).max(0.0) / std::f32::consts::PI);
        c += GROUND_ALBEDO * lit * view_t;
    } else if atmosphere.sun_disk && cos > SUN_DISK.cos() {
        c += view_t * 20.0;
    }
    // Sun irradiance of 20 in these units puts a clear noon zenith near 0.5 at exposure 1.
    c * 20.0 * atmosphere.exposure
}

/// Direction of texel (u, v in 0..1, v = row 0 at the top) of cube face `face` (+X, -X, +Y, -Y, +Z, -Z), in the
/// convention `texture_cube` samples with.
fn face_direction(face: usize, u: f32, v: f32) -> Vec3 {
    let sc = 2.0 * u - 1.0;
    let tc = 2.0 * v - 1.0;
    match face {
        0 => Vec3::new(1.0, -tc, -sc),
        1 => Vec3::new(-1.0, -tc, sc),
        2 => Vec3::new(sc, 1.0, tc),
        3 => Vec3::new(sc, -1.0, -tc),
        4 => Vec3::new(sc, -tc, 1.0),
        _ => Vec3::new(-sc, -tc, -1.0),
    }
    .normalize()
}

/// The six faces (+X, -X, +Y, -Y, +Z, -Z) of the sky for a sun whose light travels along `sun_direction` (the scene
/// sun's `direction`, pointing away from the sun), as sRGB images ready for `Assets::add_cubemap`.
pub fn sky_faces(sun_direction: Vec3, atmosphere: &Atmosphere, size: u32) -> [ImageData; 6] {
    std::array::from_fn(|face| sky_face(face, sun_direction, atmosphere, size))
}

/// One face (0..6 = +X, -X, +Y, -Y, +Z, -Z) of [`sky_faces`], so a re-bake can be spread over frames.
pub fn sky_face(face: usize, sun_direction: Vec3, atmosphere: &Atmosphere, size: u32) -> ImageData {
    detailed_face(face, sun_direction, atmosphere, size, SkyDetails::default())
}

fn detailed_face(face: usize, sun_direction: Vec3, atmosphere: &Atmosphere, size: u32, details: SkyDetails) -> ImageData {
    let size = size.clamp(4, 512);
    let to_sun = if sun_direction.length_squared() > 1e-12 { -sun_direction.normalize() } else { Vec3::Y };
    // At night, resolve the stars and moon on a finer grid without multiplying the expensive
    // scattering integrations. Include grid borders so adjacent faces interpolate the same edge.
    let celestial = to_sun.y < -0.015 && (details.moon || details.stars > 0.0);
    let size = if celestial { NIGHT_FACE_SIZE } else { size };
    let n = LIVE_FACE_SIZE as usize;
    let mut scattered = Vec::with_capacity(if celestial { (n + 1).pow(2) } else { 0 });
    if celestial {
        for y in 0..=n {
            for x in 0..=n {
                let dir = face_direction(face, x as f32 / n as f32, y as f32 / n as f32);
                scattered.push(sky_radiance(dir, to_sun, atmosphere));
            }
        }
    }
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let u = (x as f32 + 0.5) / size as f32;
            let v = (y as f32 + 0.5) / size as f32;
            let dir = face_direction(face, u, v);
            let c = if celestial {
                let (s, t) = (u * n as f32, v * n as f32);
                let i = t as usize * (n + 1) + s as usize;
                let row = |j: usize| scattered[j].lerp(scattered[j + 1], s.fract());
                row(i).lerp(row(i + n + 1), t.fract())
            } else {
                sky_radiance(dir, to_sun, atmosphere)
            };
            let c = if details == SkyDetails::default() { c } else { details.radiance(dir, to_sun, c, atmosphere.exposure) };
            let srgb = crate::color::Color::rgb(c.x.clamp(0.0, 1.0), c.y.clamp(0.0, 1.0), c.z.clamp(0.0, 1.0));
            pixels.extend_from_slice(&linear_to_srgb8(srgb));
        }
    }
    ImageData::new(size, size, pixels)
}

fn linear_to_srgb8(c: crate::color::Color) -> [u8; 4] {
    let f = |v: f32| {
        let s = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        (s.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    [f(c.r), f(c.g), f(c.b), 255]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noon_sky_is_blue_overhead_and_a_low_sun_reddens_the_horizon() {
        let a = Atmosphere::default();
        let zenith = sky_radiance(Vec3::Y, Vec3::new(1.0, 1.0, 0.0).normalize(), &a);
        assert!(zenith.z > zenith.y && zenith.y > zenith.x, "a noon zenith is blue: {zenith}");
        let to_sun = Vec3::new(1.0, 0.02, 0.0).normalize();
        let sunset = sky_radiance(Vec3::new(1.0, 0.05, 0.0).normalize(), to_sun, &a);
        assert!(sunset.x > sunset.z, "near a setting sun the sky is red: {sunset}");
        let below = sky_radiance(-Vec3::Y, Vec3::Y, &a);
        assert!(below.length() > 0.0 && below.length() < zenith.length() * 4.0, "the ground is lit, not black: {below}");
    }

    #[test]
    fn faces_are_deterministic_and_finite() {
        let a = Atmosphere { turbidity: 3.0, ..Default::default() };
        let one = sky_faces(Vec3::new(-0.4, -1.0, -0.3), &a, 8);
        let two = sky_faces(Vec3::new(-0.4, -1.0, -0.3), &a, 8);
        assert!(one.iter().zip(&two).all(|(x, y)| x.pixels == y.pixels));
        assert!(one.iter().all(|f| f.width == 8 && f.pixels.len() == 8 * 8 * 4));
    }

    #[test]
    fn sky_layers_follow_sunlight_and_do_not_reshuffle_between_bakes() {
        let a = Atmosphere::default();
        let stars = SkyDetails { stars: 1.0, ..Default::default() };
        let moon = SkyDetails { moon: true, ..stars };
        assert_eq!(detailed_face(2, Vec3::NEG_Y, &a, 8, moon).pixels, sky_face(2, Vec3::NEG_Y, &a, 8).pixels);
        let night = detailed_face(2, Vec3::Y, &a, 64, stars);
        let count = night.pixels.as_chunks::<4>().0.iter().filter(|rgba| rgba[2] > 45).count();
        assert!((1..512).contains(&count), "expected a sparse star field: {count}");
        assert_eq!(night.pixels, detailed_face(2, Vec3::Y, &a, 64, stars).pixels);
        let moonlit = detailed_face(2, Vec3::Y, &a, 64, moon);
        let width = moonlit.width as usize;
        let center = (width / 2 * width + width / 2) * 4 + 2;
        assert!(moonlit.pixels[center] > 230, "the moon should rise opposite the sun");
        assert!(moonlit.pixels[center + 4 * (width / 4)] > 70, "moonlight also reaches the sky away from the disc");
        let overcast = SkyDetails { clouds: 1.0, ..moon };
        assert!(detailed_face(2, Vec3::Y, &a, 64, overcast).pixels[center] < 100);
        assert_ne!(detailed_face(2, Vec3::NEG_Y, &a, 8, overcast).pixels, sky_face(2, Vec3::NEG_Y, &a, 8).pixels);
    }
}

/// The atmosphere sky of a world (`sky { atmosphere = true }`), re-baked when the sun turns (time of day).
#[derive(Clone, Debug)]
pub struct LiveSky {
    pub atmosphere: Atmosphere,
    pub details: SkyDetails,
    /// Re-bake when the sun moves; `false` keeps the sky as it was baked.
    pub follow_sun: bool,
    /// The sun direction the current cube was baked for.
    pub baked_for: Vec3,
    /// The cube it is baked into; re-bakes replace its faces in place.
    pub cube: crate::CubemapId,
    /// Game time (s) of the last bake.
    pub baked_at: f64,
    /// A re-bake in progress: the sun it is for and the faces done so far (one more each frame).
    pending: Option<(Vec3, Vec<ImageData>)>,
}

impl LiveSky {
    pub fn new(atmosphere: Atmosphere, follow_sun: bool, baked_for: Vec3, cube: crate::CubemapId, baked_at: f64) -> Self {
        Self { atmosphere, details: SkyDetails::default(), follow_sun, baked_for, cube, baked_at, pending: None }
    }

    fn face(&self, face: usize, sun: Vec3) -> ImageData {
        // Keep the optional layers at their initial resolution, still one face per frame.
        let size = if self.details == SkyDetails::default() { LIVE_FACE_SIZE } else { DEFAULT_FACE_SIZE };
        detailed_face(face, sun, &self.atmosphere, size, self.details)
    }
}

/// Face size of a re-bake while the sun moves: a quarter of the pixels of the first bake, so one face costs about a
/// millisecond; the sky is a smooth gradient that the cube filter hides at this size.
pub const LIVE_FACE_SIZE: u32 = 32;

/// The sun must turn this far (cosine of about half a degree) before the sky is baked again.
const REBAKE_COS: f32 = 0.999_96;
/// And at most this often (s of game time): a bake costs milliseconds on the CPU plus a new image-based lighting
/// prefilter on the GPU, and a sky that changes four times a second already looks continuous.
const REBAKE_SECONDS: f64 = 0.25;

/// Bakes the atmosphere for the current sun into a new pinned cube.
pub fn bake(world: &mut crate::World, atmosphere: &Atmosphere) -> Result<crate::CubemapId, String> {
    bake_detailed(world, atmosphere, SkyDetails::default())
}

/// Bake optional layers into the same cube used by the background and both IBL filters.
pub fn bake_detailed(world: &mut crate::World, atmosphere: &Atmosphere, details: SkyDetails) -> Result<crate::CubemapId, String> {
    let faces = std::array::from_fn(|face| detailed_face(face, world.scene.sun.direction, atmosphere, DEFAULT_FACE_SIZE, details));
    let cube = world.assets.add_cubemap(faces)?;
    world.assets.pin_cubemap(cube);
    Ok(cube)
}

/// Once a frame: re-bakes the live sky when the sun has turned, and points the scene sky at the new cube. A sky the
/// game replaced (another cube, or none) ends the live sky.
pub fn update(world: &mut crate::World) {
    let Some(mut live) = world.live_sky.take() else { return };
    let showing = world.scene.sky.as_ref().is_some_and(|s| s.cubemap == Some(live.cube));
    if !showing {
        world.assets.unpin_cubemap(live.cube);
        world.assets.free_cubemap(live.cube);
        return;
    }
    // A re-bake in progress gets one more face this frame; the cube changes once all six are done.
    if let Some((sun, mut faces)) = live.pending.take() {
        faces.push(live.face(faces.len(), sun));
        if faces.len() < 6 {
            live.pending = Some((sun, faces));
        } else if let Ok(faces) = <[ImageData; 6]>::try_from(faces)
            && let Err(e) = world.assets.replace_cubemap(live.cube, faces)
        {
            log::warn!("sky: cannot re-bake the atmosphere for the new sun ({e}); keeping the old sky");
        }
        world.live_sky = Some(live);
        return;
    }
    let sun = world.scene.sun.direction.try_normalize().unwrap_or(Vec3::NEG_Y);
    let now = world.time.elapsed;
    let turned = sun.dot(live.baked_for.try_normalize().unwrap_or(Vec3::NEG_Y)) < REBAKE_COS;
    if live.follow_sun && turned && now - live.baked_at >= REBAKE_SECONDS {
        live.pending = Some((world.scene.sun.direction, vec![live.face(0, world.scene.sun.direction)]));
        live.baked_for = sun;
        live.baked_at = now;
    }
    world.live_sky = Some(live);
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use crate::{Sky, World};

    fn world_with_live_sky(follow_sun: bool) -> World {
        let mut w = World::new();
        w.scene.sun.direction = Vec3::new(0.0, -1.0, 0.3);
        let atmosphere = Atmosphere::default();
        let cube = bake(&mut w, &atmosphere).unwrap();
        w.scene.sky = Some(Sky { cubemap: Some(cube), ..Sky::default() });
        w.live_sky = Some(LiveSky::new(atmosphere, follow_sun, w.scene.sun.direction, cube, 0.0));
        w
    }

    #[test]
    fn a_turning_sun_re_bakes_the_same_cube_at_most_four_times_a_second() {
        let mut w = world_with_live_sky(true);
        let cube = w.live_sky.as_ref().unwrap().cube;
        let cubes = w.assets.cubemap_count();
        let uid = w.assets.cubemap_uid(cube);
        w.time.elapsed = 1.0;
        update(&mut w);
        assert_eq!(w.assets.cubemap_uid(cube), uid, "a still sun bakes nothing");
        // The sun turns every frame (60 fps for one second): four bakes, not sixty.
        let mut bakes = 0;
        let mut last = uid;
        for frame in 0..60 {
            let a = frame as f32 * 0.02;
            w.scene.sun.direction = Vec3::new(a.sin(), -0.6, a.cos());
            w.time.elapsed = 1.0 + frame as f64 / 60.0;
            update(&mut w);
            if w.assets.cubemap_uid(cube) != last {
                bakes += 1;
                last = w.assets.cubemap_uid(cube);
            }
        }
        assert!((3..=5).contains(&bakes), "{bakes} bakes in one second");
        assert_eq!(w.assets.cubemap_count(), cubes, "re-bakes reuse the cube instead of adding new ones");
        assert_eq!(w.scene.sky.unwrap().cubemap, Some(cube));
        assert_eq!(w.live_sky.as_ref().unwrap().cube, cube);
        // Spread over frames: no single frame bakes more than one face.
        let t = std::time::Instant::now();
        update(&mut w);
        assert!(t.elapsed().as_secs_f32() < 0.05, "one frame of a re-bake took {:?}", t.elapsed());
    }

    #[test]
    fn a_fixed_sky_or_a_replaced_sky_stops_following() {
        let mut w = world_with_live_sky(false);
        let uid = w.assets.cubemap_uid(w.live_sky.as_ref().unwrap().cube);
        w.scene.sun.direction = Vec3::new(0.8, -0.2, 0.3);
        w.time.elapsed = 10.0;
        for _ in 0..10 {
            update(&mut w);
        }
        assert_eq!(w.assets.cubemap_uid(w.live_sky.as_ref().unwrap().cube), uid, "follow_sun = false keeps the bake");
        w.scene.sky = Some(Sky::default());
        update(&mut w);
        assert!(w.live_sky.is_none(), "the game set another sky");
    }
}

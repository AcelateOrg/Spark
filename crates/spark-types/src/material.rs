pub mod wire;

use glam::Vec2;
use spark_reflect::{Reflect, ReflectEnum};

use crate::color::Color;
use crate::handles::ShaderId;
use crate::handles::TextureId;

/// How a material is combined with what is behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, ReflectEnum, serde::Serialize, serde::Deserialize)]
pub enum BlendMode {
    /// `Alpha` when `color.a < 1`, otherwise `Opaque`.
    #[default]
    #[reflect(name = "auto")]
    Auto,
    /// Solid; pixels with alpha < 0.01 are cut out (foliage, fences).
    #[reflect(name = "opaque")]
    Opaque,
    /// See-through (glass, water, fading objects). Drawn after opaque objects, back to front.
    #[reflect(name = "alpha")]
    Alpha,
    /// Adds light (fire, lasers, glow). Drawn with the transparent objects.
    #[reflect(name = "additive")]
    Additive,
}

impl BlendMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(Self::Auto),
            "opaque" => Some(Self::Opaque),
            "alpha" | "transparent" => Some(Self::Alpha),
            "additive" | "add" => Some(Self::Additive),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Opaque => "opaque",
            Self::Alpha => "alpha",
            Self::Additive => "additive",
        }
    }
}

/// glTF UV transform about the top-left origin: scale, rotate in radians, then translate.
/// Independent of the underlying image: even the RGB and alpha of a packed map may use different UVs.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TextureTransform {
    pub offset: Vec2,
    pub scale: Vec2,
    pub rotation: f32,
}

impl TextureTransform {
    pub const IDENTITY: Self = Self { offset: Vec2::ZERO, scale: Vec2::ONE, rotation: 0.0 };

    pub fn is_finite(self) -> bool {
        self.offset.is_finite() && self.scale.is_finite() && self.rotation.is_finite()
    }
}

impl Default for TextureTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// How a mesh looks. Lit by the sun + ambient unless `unlit`.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, serde::Serialize, serde::Deserialize)]
pub struct Material {
    /// Base color (multiplied with the texture).
    #[reflect(lua = "color")]
    pub color: Color,
    /// Base color texture (a runtime handle; no scene-file form until assets have paths).
    #[reflect(readonly, transient)]
    pub texture: Option<TextureId>,
    /// Texture repeats across the surface (e.g. `(4, 4)` on a ground plane).
    pub tiling: Vec2,
    /// Ignore lighting: shows the exact color (UI, glowing things, sprites).
    pub unlit: bool,
    /// Surface shader (`None` = `RenderSettings::shader`, else the engine default).
    #[reflect(readonly, transient, lua = "shader")]
    pub shader: Option<ShaderId>,
    /// Free per-material numbers for custom shaders (`object.data` in WGSL).
    #[reflect(lua = "data")]
    pub data: [f32; 4],
    /// Blending with the background (see [`BlendMode`]).
    #[reflect(lua = "blend")]
    pub blend: BlendMode,
    /// Draw back faces too (leaves, flags, planes seen from below).
    #[reflect(lua = "double_sided")]
    pub double_sided: bool,
    /// Casts a shadow from the sun (`RenderSettings::shadows`).
    #[reflect(lua = "cast_shadow")]
    pub cast_shadow: bool,
    /// Physically based shading (Cook-Torrance GGX with `metallic` / `roughness`) instead of the
    /// classic diffuse look. Turned on by [`Material::pbr`], `with_metallic`, `with_roughness`.
    #[reflect(lua = "pbr")]
    pub pbr: bool,
    /// 0 = dielectric (plastic, wood, stone), 1 = metal. Used when `pbr` is on. Out-of-range values are clamped
    /// (like [`Material::with_metallic`], which also turns `pbr` on; writing the field alone does not).
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01, lua = "metallic")]
    pub metallic: f32,
    /// 0 = mirror-smooth, 1 = fully rough. Used when `pbr` is on. Out-of-range values are clamped
    /// (like [`Material::with_roughness`], which also turns `pbr` on; writing the field alone does not).
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01, lua = "roughness")]
    pub roughness: f32,
    /// Light the surface emits by itself, added after lighting (black = none). Works in every mode.
    #[reflect(lua = "emissive")]
    pub emissive: Color,
    /// Tangent-space normal map (OpenGL convention: green points along +V). Works with and without `pbr`.
    #[reflect(readonly, transient, lua = "normal_map")]
    pub normal_map: Option<TextureId>,
    /// Packed surface data (used when `pbr` is on): R = ambient occlusion, G = roughness, B = metallic; each is
    /// multiplied with `roughness` / `metallic`. Like the normal map it holds data, not colors.
    #[reflect(readonly, transient, lua = "orm_map")]
    pub orm_map: Option<TextureId>,
    /// Where the surface emits light: multiplied with `emissive` (so set `emissive` too, usually white). Colors.
    #[reflect(readonly, transient, lua = "emissive_map")]
    pub emissive_map: Option<TextureId>,
    /// Opaque surfaces: pixels with less alpha are cut out (leaves, fences). Blended surfaces ignore it.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01, lua = "alpha_cutoff")]
    pub alpha_cutoff: f32,
    /// A clear lacquer layer over the surface (car paint, varnished wood, glazed ceramic): 0 = none, 1 = full.
    /// It adds its own sharp highlight and reflection on top and dims what is under it by its Fresnel. Used when `pbr` is on.
    #[serde(default)]
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01, no_lua)]
    pub clearcoat: f32,
    /// Roughness of the clear coat layer (0 = mirror lacquer, 1 = matte).
    #[serde(default = "default_clearcoat_roughness")]
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01, no_lua)]
    pub clearcoat_roughness: f32,
    /// Soft retro-reflective sheen of fabrics (velvet, cotton, felt, dusty surfaces): a glow at grazing angles tinted by
    /// the base color. 0 = none, 1 = full. Used when `pbr` is on.
    #[serde(default)]
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01, no_lua)]
    pub sheen: f32,
    /// How spread the sheen is (0.3 = satin, 1 = velvet).
    #[serde(default = "default_sheen_roughness")]
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01, no_lua)]
    pub sheen_roughness: f32,
    /// Optional independent fabric tint (sRGB like other Spark colors). Without it, sheen keeps the legacy base tint.
    #[serde(default)]
    #[reflect(no_lua)]
    pub sheen_color: Option<Color>,
    /// Multiplies the fabric tint with the texture's sRGB color, ignoring alpha.
    #[serde(default)]
    #[reflect(readonly, transient, no_lua)]
    pub sheen_color_map: Option<TextureId>,
    /// Multiplies the fabric roughness with the texture's linear alpha, ignoring RGB.
    #[serde(default)]
    #[reflect(readonly, transient, no_lua)]
    pub sheen_roughness_map: Option<TextureId>,
    /// Imported UV transform for the fabric RGB map. Applied after material tiling.
    #[serde(default)]
    #[reflect(hidden, no_lua)]
    pub sheen_color_uv: TextureTransform,
    /// Imported UV transform for the fabric alpha map. Separate even for a packed image.
    #[serde(default)]
    #[reflect(hidden, no_lua)]
    pub sheen_roughness_uv: TextureTransform,
    /// How much of the opaque scene behind the surface shows through (glass, water, ice): 0 = solid, 1 = fully
    /// transmissive. Turns the material transparent and PBR on (see [`Material::with_transmission`]).
    #[serde(default)]
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01, no_lua)]
    pub transmission: f32,
    /// Index of refraction of a transmissive surface (1.5 = glass, 1.33 = water, 2.4 = diamond). Bends the image
    /// behind the surface. Clamped to 1..3 so the shader never refracts backwards or explodes.
    #[serde(default = "default_ior")]
    #[reflect(range = 1.0..=3.0, clamp, step = 0.01, no_lua)]
    pub ior: f32,
    /// How far light travels through a transmissive volume (metres): the thicker the glass, the darker and more
    /// tinted what is behind it. Also the distance the refracted image is offset by.
    #[serde(default = "default_transmission_thickness")]
    #[reflect(range = 0.0..=10.0, clamp, step = 0.01, no_lua)]
    pub thickness: f32,
    /// Colour a transmissive volume keeps after [`TRANSMISSION_TINT_DISTANCE`] metres: grey-brown glass, green
    /// water, blue ice. White keeps every colour (no absorption). See [`Material::transmission_absorption`].
    #[serde(default = "default_transmission_tint")]
    #[reflect(no_lua)]
    pub transmission_tint: Color,
    /// Subsurface scattering (skin, wax, marble, leaves): 0 = none, 1 = full. Light wraps past the terminator and
    /// shines through thin parts; the tint and the mean free path are set by [`Self::with_subsurface`]. Used when `pbr`
    /// is on.
    #[serde(default)]
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01, no_lua)]
    pub subsurface: f32,
    /// Colour of the light that scatters through the material: the red rim of an ear, the green of a back-lit leaf.
    #[serde(default)]
    #[reflect(no_lua)]
    pub subsurface_color: Color,
    /// How far light travels inside the material before it is absorbed (metres): small = marble, large = wax.
    #[serde(default = "default_subsurface_radius")]
    #[reflect(step = 0.001, no_lua)]
    pub subsurface_radius: f32,
    /// How much material the light crosses on its way out (metres): a leaf is a fraction of a millimetre, a candle a
    /// few centimetres, a statue too thick to glow. A thin part transmits more.
    #[serde(default = "default_subsurface_thickness")]
    #[reflect(step = 0.001, no_lua)]
    pub subsurface_thickness: f32,
}

/// Mean free path of light inside a scattering material, metres (skin, wax: a few centimetres).
pub const DEFAULT_SUBSURFACE_RADIUS: f32 = 0.1;
/// Thickness of a material that scatters, metres: a sheet or a small volume rather than a solid block.
pub const DEFAULT_SUBSURFACE_THICKNESS: f32 = 0.05;
/// Below this the surface stops being a volume and the transmission term turns to noise.
const MIN_SUBSURFACE_RADIUS: f32 = 0.001;
/// Above this every material would glow through like a leaf; the shader clamps to the same range.
const MAX_SUBSURFACE_RADIUS: f32 = 1.0;
/// Thickest material whose back-light transmission is still modelled, metres.
const MAX_SUBSURFACE_THICKNESS: f32 = 1.0;

fn default_sheen_roughness() -> f32 {
    0.5
}

fn default_subsurface_radius() -> f32 {
    DEFAULT_SUBSURFACE_RADIUS
}

fn default_subsurface_thickness() -> f32 {
    DEFAULT_SUBSURFACE_THICKNESS
}

fn default_clearcoat_roughness() -> f32 {
    0.05
}

fn default_ior() -> f32 {
    1.5
}

fn default_transmission_thickness() -> f32 {
    0.05
}

fn default_transmission_tint() -> Color {
    Color::WHITE
}

/// Distance (metres) at which [`Material::transmission_tint`] is the colour light keeps after passing through the
/// volume: the default [`Material::thickness`]. `transmission_absorption` turns the tint into a per-metre coefficient
/// at this reference, so the shader only multiplies by the actual thickness.
pub const TRANSMISSION_TINT_DISTANCE: f32 = 0.05;

/// Roughness a material gets when `with_transmission` turns PBR on for it: sharp glass, not frosted.
const GLASS_DEFAULT_ROUGHNESS: f32 = 0.05;

/// Darkest tint channel the absorption may derive from (`ln(0)` is infinite; a tint of 0 keeps nothing).
const TRANSMISSION_TINT_FLOOR: f32 = 1e-4;

/// The fields of a [`Material`] that hold assets: in scene files and commands they are project paths
/// (`texture = "assets/wall.png"`, `"assets/robot.glb#2"` for the third texture inside a model).
pub const MATERIAL_ASSETS: [&str; 7] =
    ["texture", "shader", "normal_map", "orm_map", "emissive_map", "sheen_color_map", "sheen_roughness_map"];

impl Default for Material {
    fn default() -> Self {
        Self {
            color: Color::WHITE,
            texture: None,
            tiling: Vec2::ONE,
            unlit: false,
            shader: None,
            data: [0.0; 4],
            blend: BlendMode::Auto,
            double_sided: false,
            cast_shadow: true,
            pbr: false,
            metallic: 0.0,
            roughness: 0.5,
            emissive: Color::BLACK,
            normal_map: None,
            orm_map: None,
            emissive_map: None,
            alpha_cutoff: 0.3,
            clearcoat: 0.0,
            clearcoat_roughness: default_clearcoat_roughness(),
            sheen: 0.0,
            sheen_roughness: default_sheen_roughness(),
            sheen_color: None,
            sheen_color_map: None,
            sheen_roughness_map: None,
            sheen_color_uv: TextureTransform::IDENTITY,
            sheen_roughness_uv: TextureTransform::IDENTITY,
            transmission: 0.0,
            ior: default_ior(),
            thickness: default_transmission_thickness(),
            transmission_tint: default_transmission_tint(),
            subsurface: 0.0,
            subsurface_color: Color::WHITE,
            subsurface_radius: DEFAULT_SUBSURFACE_RADIUS,
            subsurface_thickness: DEFAULT_SUBSURFACE_THICKNESS,
        }
    }
}

impl Material {
    /// All referenced textures, including optional fabric maps. Used for validation and lifetime tracking.
    pub fn textures(&self) -> impl Iterator<Item = TextureId> {
        [self.texture, self.normal_map, self.orm_map, self.emissive_map, self.sheen_color_map, self.sheen_roughness_map]
            .into_iter()
            .flatten()
    }

    /// The same slots as [`Self::textures`], including vacant ones, for asset remapping.
    pub fn texture_slots_mut(&mut self) -> [&mut Option<TextureId>; 6] {
        [
            &mut self.texture,
            &mut self.normal_map,
            &mut self.orm_map,
            &mut self.emissive_map,
            &mut self.sheen_color_map,
            &mut self.sheen_roughness_map,
        ]
    }

    /// Lit, solid color.
    pub fn color(color: Color) -> Self {
        Self { color, ..Default::default() }
    }

    /// Unlit, solid color.
    pub fn unlit(color: Color) -> Self {
        Self { color, unlit: true, ..Default::default() }
    }

    /// Lit, textured.
    pub fn textured(texture: TextureId) -> Self {
        Self { texture: Some(texture), ..Default::default() }
    }

    pub fn with_color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    pub fn with_texture(mut self, texture: TextureId) -> Self {
        self.texture = Some(texture);
        self
    }

    pub fn with_tiling(mut self, x: f32, y: f32) -> Self {
        self.tiling = Vec2::new(x, y);
        self
    }

    pub fn with_unlit(mut self, unlit: bool) -> Self {
        self.unlit = unlit;
        self
    }

    pub fn with_shader(mut self, shader: Option<ShaderId>) -> Self {
        self.shader = shader;
        self
    }

    pub fn with_blend(mut self, blend: BlendMode) -> Self {
        self.blend = blend;
        self
    }

    pub fn with_double_sided(mut self, on: bool) -> Self {
        self.double_sided = on;
        self
    }

    /// The blend mode actually used (`Auto` resolved). A transmissive material always blends: its pixel carries the
    /// refracted scene, so it must be composited after the opaque pass, never written into it.
    pub fn effective_blend(&self) -> BlendMode {
        if self.transmission > 0.0 {
            return BlendMode::Alpha;
        }
        match self.blend {
            BlendMode::Auto if self.color.a < 0.999 => BlendMode::Alpha,
            BlendMode::Auto => BlendMode::Opaque,
            b => b,
        }
    }

    /// Drawn in the transparent pass (no depth writes, sorted back to front).
    pub fn is_transparent(&self) -> bool {
        matches!(self.effective_blend(), BlendMode::Alpha | BlendMode::Additive)
    }

    pub fn with_data(mut self, data: [f32; 4]) -> Self {
        self.data = data;
        self
    }

    /// PBR material: base `color`, `metallic` (0..1) and `roughness` (0..1).
    pub fn pbr(color: Color, metallic: f32, roughness: f32) -> Self {
        Self::color(color).with_metallic(metallic).with_roughness(roughness)
    }

    /// Sets `metallic` (clamped to 0..1) and turns on PBR shading.
    pub fn with_metallic(mut self, metallic: f32) -> Self {
        self.metallic = unit(metallic);
        self.pbr = true;
        self
    }

    /// Sets `roughness` (clamped to 0..1) and turns on PBR shading.
    pub fn with_roughness(mut self, roughness: f32) -> Self {
        self.roughness = unit(roughness);
        self.pbr = true;
        self
    }

    /// Adds fabric sheen (`amount` and its `roughness`, both clamped to 0..1) and turns PBR shading on.
    pub fn with_sheen(mut self, amount: f32, roughness: f32) -> Self {
        self.sheen = unit(amount);
        self.sheen_roughness = unit(roughness);
        self.pbr = true;
        self
    }

    /// A glTF-style fabric layer with independent color, full amount and its own roughness.
    /// The tint is sRGB like the base color. Use [`Self::with_sheen`] to adjust the amount.
    pub fn with_sheen_color(mut self, color: Color, roughness: f32) -> Self {
        self.sheen_color = Some(Color::rgb(unit(color.r), unit(color.g), unit(color.b)));
        self.with_sheen(1.0, roughness)
    }

    /// Set or clear the two fabric maps; they may use the same texture.
    pub fn with_sheen_maps(mut self, color: Option<TextureId>, roughness: Option<TextureId>) -> Self {
        self.sheen_color_map = color;
        self.sheen_roughness_map = roughness;
        self
    }

    /// The two sheen UV mappings, in texture-slot order (RGB, alpha).
    pub fn sheen_uv(&self) -> [TextureTransform; 2] {
        [self.sheen_color_uv, self.sheen_roughness_uv]
    }

    /// Adds a clear coat layer (`amount` and its `roughness`, both clamped to 0..1) and turns PBR shading on.
    pub fn with_clearcoat(mut self, amount: f32, roughness: f32) -> Self {
        self.clearcoat = amount.clamp(0.0, 1.0);
        self.clearcoat_roughness = roughness.clamp(0.0, 1.0);
        self.pbr = true;
        self
    }

    /// Glass, water or ice: `amount` of the opaque scene behind the surface shows through, bent by `ior` (1.5 = glass,
    /// 1.33 = water), tinted by `thickness` metres of the volume and by `tint` (the colour kept after
    /// [`TRANSMISSION_TINT_DISTANCE`] metres). Turns the material transparent and PBR on; a material that was not PBR
    /// gets sharp glass roughness, so the refracted image stays recognizable.
    pub fn with_transmission(mut self, amount: f32, ior: f32, thickness: f32, tint: Color) -> Self {
        let was_pbr = self.pbr;
        self.transmission = unit(amount);
        self.ior = if ior.is_finite() { ior.clamp(1.0, 3.0) } else { default_ior() };
        self.thickness = if thickness.is_finite() { thickness.max(0.0) } else { 0.0 };
        self.transmission_tint = tint;
        self.blend = BlendMode::Alpha;
        self.pbr = true;
        if !was_pbr {
            self.roughness = GLASS_DEFAULT_ROUGHNESS;
        }
        self
    }

    /// Beer-Lambert absorption coefficient per metre, from [`Material::transmission_tint`] at
    /// [`TRANSMISSION_TINT_DISTANCE`]: light keeps `exp(-absorption * distance)` of its colour. White tint = 0 (no
    /// absorption); a tint of 0 is floored so the coefficient stays finite.
    pub fn transmission_absorption(&self) -> [f32; 3] {
        let tint = self.transmission_tint.to_linear();
        let per_metre = |v: f32| -(v.clamp(TRANSMISSION_TINT_FLOOR, 1.0).ln()) / TRANSMISSION_TINT_DISTANCE;
        [per_metre(tint[0]), per_metre(tint[1]), per_metre(tint[2])]
    }

    /// Subsurface scattering (`amount` clamped to 0..1) for skin, wax, marble and back-lit leaves, and turns PBR
    /// shading on. `color` tints the light that scatters through the material; `radius` is its mean free path in
    /// metres (0.001..1), a few centimetres for skin and wax. The thickness the light crosses is
    /// [`Self::subsurface_thickness`] ([`Self::with_subsurface_thickness`]).
    pub fn with_subsurface(mut self, amount: f32, color: Color, radius: f32) -> Self {
        self.subsurface = unit(amount);
        self.subsurface_color = color;
        self.subsurface_radius =
            if radius.is_nan() { MIN_SUBSURFACE_RADIUS } else { radius.clamp(MIN_SUBSURFACE_RADIUS, MAX_SUBSURFACE_RADIUS) };
        self.pbr = true;
        self
    }

    /// How much material light crosses on its way out, in metres (clamped to 0..1): a leaf is a fraction of a
    /// millimetre, a wax candle a few centimetres. [`Self::with_subsurface`] keeps the default
    /// [`DEFAULT_SUBSURFACE_THICKNESS`].
    pub fn with_subsurface_thickness(mut self, thickness: f32) -> Self {
        self.subsurface_thickness = if thickness.is_nan() { 0.0 } else { thickness.clamp(0.0, MAX_SUBSURFACE_THICKNESS) };
        self
    }

    pub fn with_emissive(mut self, emissive: Color) -> Self {
        self.emissive = emissive;
        self
    }

    pub fn with_orm_map(mut self, orm_map: Option<TextureId>) -> Self {
        self.orm_map = orm_map;
        self
    }

    pub fn with_emissive_map(mut self, emissive_map: Option<TextureId>) -> Self {
        self.emissive_map = emissive_map;
        self
    }

    pub fn with_normal_map(mut self, normal_map: Option<TextureId>) -> Self {
        self.normal_map = normal_map;
        self
    }
}

/// Clamps to 0..1; NaN becomes 0 so it never reaches the shader.
fn unit(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_blend_auto_alpha() {
        let m = Material::color(Color::rgba(1.0, 1.0, 1.0, 0.5));
        assert_eq!(m.effective_blend(), BlendMode::Alpha);
    }

    #[test]
    fn effective_blend_auto_opaque() {
        let m = Material::color(Color::WHITE);
        assert_eq!(m.effective_blend(), BlendMode::Opaque);
    }

    #[test]
    fn blend_parse_roundtrip() {
        for &mode in &[BlendMode::Auto, BlendMode::Opaque, BlendMode::Alpha, BlendMode::Additive] {
            assert_eq!(BlendMode::parse(mode.name()), Some(mode));
        }
    }

    #[test]
    fn material_builder_chain() {
        let m = Material::color(Color::RED).with_blend(BlendMode::Additive).with_double_sided(true).with_tiling(2.0, 3.0);
        assert_eq!(m.blend, BlendMode::Additive);
        assert!(m.double_sided);
        assert_eq!(m.tiling, Vec2::new(2.0, 3.0));
    }

    #[test]
    fn pbr_is_opt_in() {
        let m = Material::default();
        assert!(!m.pbr, "existing games keep the classic look");
        assert_eq!((m.metallic, m.roughness, m.emissive, m.normal_map), (0.0, 0.5, Color::BLACK, None));
    }

    #[test]
    fn pbr_builders_clamp_and_enable() {
        let m = Material::pbr(Color::RED, 2.0, -1.0);
        assert!(m.pbr);
        assert_eq!((m.metallic, m.roughness), (1.0, 0.0));
        assert_eq!(m.color, Color::RED);
        assert!(Material::default().with_roughness(0.5).pbr, "even the default value turns PBR on");
        let n = Material::pbr(Color::RED, f32::NAN, f32::NAN);
        assert_eq!((n.metallic, n.roughness), (0.0, 0.0), "NaN never reaches the shader");
        let e = Material::default().with_emissive(Color::BLUE);
        assert!(!e.pbr, "emissive works without PBR");
    }

    #[test]
    fn transmission_enables_glass_defaults_and_never_stays_opaque() {
        let m = Material::color(Color::RED).with_transmission(2.0, -1.0, -3.0, Color::WHITE);
        assert_eq!(m.transmission, 1.0, "amount is clamped");
        assert_eq!(m.ior, 1.0, "ior is clamped to the physical range");
        assert_eq!(m.thickness, 0.0, "a negative path length is no path");
        assert!(m.pbr);
        assert_eq!(m.roughness, 0.05, "a fresh glass material is sharp, not frosted");
        assert!(m.is_transparent(), "transmission always blends");
        assert_eq!(m.with_blend(BlendMode::Opaque).effective_blend(), BlendMode::Alpha);

        // An existing PBR material keeps its roughness: frosted glass is a choice, not the default.
        let rough = Material::pbr(Color::WHITE, 0.0, 0.8).with_transmission(1.0, 1.5, 0.1, Color::WHITE);
        assert_eq!(rough.roughness, 0.8);
        let nan = Material::default().with_transmission(f32::NAN, f32::NAN, f32::NAN, Color::WHITE);
        assert_eq!((nan.transmission, nan.ior, nan.thickness), (0.0, 1.5, 0.0), "NaN never reaches the shader");
    }

    #[test]
    fn transmission_absorption_matches_beer_lambert() {
        let clear = Material::default().with_transmission(1.0, 1.5, 0.05, Color::WHITE);
        assert_eq!(clear.transmission_absorption(), [0.0; 3], "a white tint absorbs nothing");
        // A mid grey sRGB tint: the reference thickness keeps exactly that (linear) fraction of the light.
        let grey = Color::rgb(0.5, 0.5, 0.5);
        let m = Material::default().with_transmission(1.0, 1.5, 0.05, grey);
        let absorption = m.transmission_absorption();
        let kept = (-absorption[0] * TRANSMISSION_TINT_DISTANCE).exp();
        assert!((kept - grey.to_linear()[0]).abs() < 1e-5, "the reference thickness keeps the tint: {kept} vs {absorption:?}");
        // Twice the thickness keeps the square of it: Beer-Lambert over distance.
        let twice = (-absorption[0] * 2.0 * TRANSMISSION_TINT_DISTANCE).exp();
        assert!((twice - grey.to_linear()[0] * grey.to_linear()[0]).abs() < 1e-5, "{twice}");
        // A black tint is floored to a large but finite coefficient.
        let black = Material::default().with_transmission(1.0, 1.5, 0.05, Color::BLACK);
        assert!(black.transmission_absorption().iter().all(|v| v.is_finite() && *v > 1.0));
    }

    #[test]
    fn subsurface_builder_clamps_and_turns_pbr_on() {
        let m = Material::default().with_subsurface(2.0, Color::hex(0xe08a70), 0.0);
        assert!(m.pbr, "scattering is part of the PBR path");
        assert_eq!(m.subsurface, 1.0);
        assert_eq!(m.subsurface_color, Color::hex(0xe08a70));
        assert_eq!((m.subsurface_radius, m.subsurface_thickness), (MIN_SUBSURFACE_RADIUS, DEFAULT_SUBSURFACE_THICKNESS));
        assert_eq!(Material::default().with_subsurface(-1.0, Color::WHITE, 9.0).subsurface_radius, MAX_SUBSURFACE_RADIUS);
        // NaN never reaches the shader.
        let n = Material::default().with_subsurface(f32::NAN, Color::WHITE, f32::NAN).with_subsurface_thickness(f32::NAN);
        assert_eq!((n.subsurface, n.subsurface_radius, n.subsurface_thickness), (0.0, MIN_SUBSURFACE_RADIUS, 0.0));
    }

    #[test]
    fn subsurface_is_off_by_default() {
        let m = Material::default();
        assert_eq!(m.subsurface, 0.0);
        assert_eq!(m.subsurface_color, Color::WHITE);
        assert_eq!((m.subsurface_radius, m.subsurface_thickness), (DEFAULT_SUBSURFACE_RADIUS, DEFAULT_SUBSURFACE_THICKNESS));
    }
}

mod uvs;
pub mod wire;

use glam::{Mat3, Vec2, Vec3};
use spark_reflect::{Reflect, ReflectEnum};

use crate::color::Color;
use crate::handles::ShaderId;
use crate::handles::TextureId;

pub use uvs::{MapTable, MapUv, MapUvs};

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

/// Whether an object turns to the camera by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, ReflectEnum, serde::Serialize, serde::Deserialize)]
pub enum Billboard {
    #[default]
    #[reflect(name = "none")]
    None,
    /// Faces the camera from every side: a glow, a name above a head.
    #[reflect(name = "full")]
    Full,
    /// Turns around the vertical axis only: a tree, a character sprite.
    #[reflect(name = "upright")]
    Upright,
}

impl Billboard {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::None),
            "full" => Some(Self::Full),
            "upright" => Some(Self::Upright),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Full => "full",
            Self::Upright => "upright",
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

    /// Turns `(x, y, 1)` into the transformed coordinates.
    pub fn matrix(self) -> Mat3 {
        let (sin, cos) = self.rotation.sin_cos();
        Mat3::from_cols(
            Vec3::new(cos * self.scale.x, -sin * self.scale.x, 0.0),
            Vec3::new(sin * self.scale.y, cos * self.scale.y, 0.0),
            self.offset.extend(1.0),
        )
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
    /// Imported coordinates of the normal, ORM and emissive maps where they differ from the base texture's: another UV
    /// set or a transform of their own. Applied after material tiling, like the fabric ones.
    #[serde(default)]
    #[reflect(hidden, no_lua)]
    pub map_uvs: MapUvs,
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
    /// Render layers the object is on, one bit each ([`MAX_RENDER_LAYERS`] of them): a camera draws, a light lights and a
    /// decal marks only objects that share a layer with it.
    #[serde(default = "all_layers")]
    #[reflect(lua = "render_layers")]
    pub layers: u32,
    /// A flat surface that shows the scene exactly: a mirror, a polished floor, still water. The scene is drawn once more
    /// for it (see `RenderSettings::mirrors`). Only on flat meshes with a low roughness, when `pbr` is on.
    #[serde(default)]
    #[reflect(lua = "mirror")]
    pub mirror: bool,
    /// A thin film over the surface whose reflection changes color with the angle: soap bubbles, petrol on water, beetles,
    /// tempered steel. 0 = none, 1 = full. Used when `pbr` is on.
    #[serde(default)]
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01, lua = "iridescence")]
    pub iridescence: f32,
    /// Thickness of that film in nanometres. It sets the colors: 100 to 300 pale gold and blue, 300 to 600 vivid, above
    /// 1000 pink and green bands.
    #[serde(default = "default_film_thickness")]
    #[reflect(range = 0.0..=2000.0, clamp, step = 5.0, lua = "iridescence_thickness")]
    pub iridescence_thickness: f32,
    /// Index of refraction of that film (1.33 = water and soap, 1.5 = oil and lacquer).
    #[serde(default = "default_film_ior")]
    #[reflect(range = 1.0..=3.0, clamp, step = 0.01, lua = "iridescence_ior")]
    pub iridescence_ior: f32,
    /// Stretches highlights along one direction of the surface: brushed metal, hair, a vinyl record. -1..1, 0 = round
    /// highlights; positive stretches them along the texture's U, negative along V. Used when `pbr` is on.
    #[serde(default)]
    #[reflect(range = -1.0..=1.0, clamp, step = 0.01, lua = "anisotropy")]
    pub anisotropy: f32,
    /// Turns the stretch direction counter-clockwise from the texture's U, radians.
    #[serde(default)]
    #[reflect(unit = "rad", step = 0.01, lua = "anisotropy_rotation")]
    pub anisotropy_rotation: f32,
    /// Relief of the surface (R, 1 = on the surface, 0 = deepest): bricks and cobbles that hide each other when seen from
    /// the side, without more triangles. Its depth is [`Self::height_scale`].
    #[serde(default)]
    #[reflect(readonly, transient, lua = "height_map")]
    pub height_map: Option<TextureId>,
    /// Depth of the height map as a share of one texture repeat (0.05 = a 5 cm deep joint on a 1 m tile).
    #[serde(default = "default_height_scale")]
    #[reflect(range = 0.0..=0.5, clamp, step = 0.005, lua = "height_scale")]
    pub height_scale: f32,
    /// Fine color repeated [`Self::detail_tiling`] times over the surface, for what the base texture is too coarse to
    /// show up close. Middle gray changes nothing, darker darkens, brighter brightens.
    #[serde(default)]
    #[reflect(readonly, transient, lua = "detail_map")]
    pub detail_map: Option<TextureId>,
    /// Fine relief (a tangent-space normal map) at the same scale, added to the normal map.
    #[serde(default)]
    #[reflect(readonly, transient, lua = "detail_normal_map")]
    pub detail_normal_map: Option<TextureId>,
    /// Repeats of the detail maps over one repeat of the base texture.
    #[serde(default = "default_detail_tiling")]
    #[reflect(range = 0.01..=1000.0, clamp, step = 0.5, lua = "detail_tiling")]
    pub detail_tiling: f32,
    /// Strength of both detail maps, 0..1.
    #[serde(default = "default_detail_strength")]
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01, lua = "detail_strength")]
    pub detail_strength: f32,
    /// Shifts the texture, in repeats: scrolling water, a frame of a sprite sheet. Only the part after the point counts.
    #[serde(default)]
    #[reflect(step = 0.01, lua = "offset")]
    pub offset: Vec2,
    /// The object turns to the camera by itself.
    #[serde(default)]
    #[reflect(lua = "billboard")]
    pub billboard: Billboard,
    /// Width of the line around the object, in pixels of a 1080 pixels high screen (0 = no outline).
    #[serde(default)]
    #[reflect(range = 0.0..=32.0, clamp, step = 0.5, lua = "outline_width")]
    pub outline_width: f32,
    /// Color of the outline.
    #[serde(default = "default_outline_color")]
    #[reflect(lua = "outline_color")]
    pub outline_color: Color,
    /// The outline shows through whatever stands in front of the object.
    #[serde(default)]
    #[reflect(lua = "outline_through")]
    pub outline_through: bool,
    /// How much the wind of the scene bends the object: 0 = not at all, 1 = like grass. It bends more towards the top.
    #[serde(default)]
    #[reflect(range = 0.0..=4.0, clamp, step = 0.05, lua = "wind")]
    pub wind: f32,
}

/// Widest outline, see [`Material::outline_width`].
pub const MAX_OUTLINE: f32 = 32.0;

fn default_outline_color() -> Color {
    Color::rgb(1.0, 0.8, 0.2)
}

/// Render layers an object, a light, a camera or a decal can be on.
pub const MAX_RENDER_LAYERS: u32 = 20;
/// Every render layer: the default of everything.
pub const ALL_LAYERS: u32 = (1 << MAX_RENDER_LAYERS) - 1;

fn all_layers() -> u32 {
    ALL_LAYERS
}

fn default_height_scale() -> f32 {
    0.05
}

fn default_detail_tiling() -> f32 {
    8.0
}

fn default_detail_strength() -> f32 {
    1.0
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

fn default_film_thickness() -> f32 {
    400.0
}

fn default_film_ior() -> f32 {
    1.33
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
pub const MATERIAL_ASSETS: [&str; 10] = [
    "texture",
    "shader",
    "normal_map",
    "orm_map",
    "emissive_map",
    "sheen_color_map",
    "sheen_roughness_map",
    "height_map",
    "detail_map",
    "detail_normal_map",
];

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
            map_uvs: MapUvs::NONE,
            transmission: 0.0,
            ior: default_ior(),
            thickness: default_transmission_thickness(),
            transmission_tint: default_transmission_tint(),
            subsurface: 0.0,
            subsurface_color: Color::WHITE,
            subsurface_radius: DEFAULT_SUBSURFACE_RADIUS,
            subsurface_thickness: DEFAULT_SUBSURFACE_THICKNESS,
            layers: ALL_LAYERS,
            mirror: false,
            iridescence: 0.0,
            iridescence_thickness: default_film_thickness(),
            iridescence_ior: default_film_ior(),
            anisotropy: 0.0,
            anisotropy_rotation: 0.0,
            height_map: None,
            height_scale: default_height_scale(),
            detail_map: None,
            detail_normal_map: None,
            detail_tiling: default_detail_tiling(),
            detail_strength: default_detail_strength(),
            offset: Vec2::ZERO,
            billboard: Billboard::None,
            outline_width: 0.0,
            outline_color: default_outline_color(),
            outline_through: false,
            wind: 0.0,
        }
    }
}

impl Material {
    /// All referenced textures, including optional fabric maps. Used for validation and lifetime tracking.
    pub fn textures(&self) -> impl Iterator<Item = TextureId> {
        let mut own = *self;
        own.texture_slots_mut().map(|slot| *slot).into_iter().flatten()
    }

    /// The same slots as [`Self::textures`], including vacant ones, for asset remapping.
    pub fn texture_slots_mut(&mut self) -> [&mut Option<TextureId>; 9] {
        [
            &mut self.texture,
            &mut self.normal_map,
            &mut self.orm_map,
            &mut self.emissive_map,
            &mut self.sheen_color_map,
            &mut self.sheen_roughness_map,
            &mut self.height_map,
            &mut self.detail_map,
            &mut self.detail_normal_map,
        ]
    }

    /// The handle in one of the texture slots of [`MATERIAL_ASSETS`] (`None` for `shader` and unknown names too).
    pub fn texture_slot(&self, field: &str) -> Option<TextureId> {
        let mut own = *self;
        own.texture_slot_mut(field).and_then(|slot| *slot)
    }

    /// One texture slot by its name in [`MATERIAL_ASSETS`].
    pub fn texture_slot_mut(&mut self, field: &str) -> Option<&mut Option<TextureId>> {
        Some(match field {
            "texture" => &mut self.texture,
            "normal_map" => &mut self.normal_map,
            "orm_map" => &mut self.orm_map,
            "emissive_map" => &mut self.emissive_map,
            "sheen_color_map" => &mut self.sheen_color_map,
            "sheen_roughness_map" => &mut self.sheen_roughness_map,
            "height_map" => &mut self.height_map,
            "detail_map" => &mut self.detail_map,
            "detail_normal_map" => &mut self.detail_normal_map,
            _ => return None,
        })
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

    /// A flat mirror. A material that was not PBR becomes polished metal in its color; one that was keeps its look and
    /// reflects as much as its roughness and metalness allow.
    pub fn with_mirror(mut self) -> Self {
        self.mirror = true;
        if !self.pbr {
            (self.pbr, self.metallic, self.roughness) = (true, 1.0, 0.0);
        }
        self
    }

    /// A thin film that reflects other colors from other angles (`amount` 0..1), `thickness` nanometres thick with index
    /// of refraction `ior`; turns PBR shading on.
    pub fn with_iridescence(mut self, amount: f32, thickness: f32, ior: f32) -> Self {
        self.iridescence = unit(amount);
        self.iridescence_thickness = if thickness.is_finite() { thickness.clamp(0.0, 2000.0) } else { default_film_thickness() };
        self.iridescence_ior = if ior.is_finite() { ior.clamp(1.0, 3.0) } else { default_film_ior() };
        self.pbr = true;
        self
    }

    /// Stretched highlights (`amount` -1..1 along the texture's U, turned by `rotation` radians); turns PBR shading on.
    pub fn with_anisotropy(mut self, amount: f32, rotation: f32) -> Self {
        self.anisotropy = if amount.is_nan() { 0.0 } else { amount.clamp(-1.0, 1.0) };
        self.anisotropy_rotation = if rotation.is_finite() { rotation } else { 0.0 };
        self.pbr = true;
        self
    }

    /// Relief from a height map, `depth` of one texture repeat deep (clamped to 0..0.5).
    pub fn with_height_map(mut self, map: Option<TextureId>, depth: f32) -> Self {
        self.height_map = map;
        self.height_scale = if depth.is_nan() { 0.0 } else { depth.clamp(0.0, 0.5) };
        self
    }

    /// Shows one frame of a sheet of `columns` x `rows` equal frames, counted from 0 along the rows from the top left.
    /// Frames past the end start over.
    pub fn with_frame(mut self, columns: u32, rows: u32, frame: u32) -> Self {
        let (columns, rows) = (columns.max(1), rows.max(1));
        let frame = frame % columns.saturating_mul(rows);
        self.tiling = Vec2::new(1.0 / columns as f32, 1.0 / rows as f32);
        self.offset = Vec2::new((frame % columns) as f32, (frame / columns) as f32) * self.tiling;
        self
    }

    /// A line around the object, `width` pixels wide on a 1080 pixels high screen; `through` shows it behind walls too.
    pub fn with_outline(mut self, color: Color, width: f32, through: bool) -> Self {
        self.outline_width = if width.is_nan() { 0.0 } else { width.clamp(0.0, MAX_OUTLINE) };
        self.outline_color = color;
        self.outline_through = through;
        self
    }

    /// Bends in the wind of the scene (0 = stiff, 1 = like grass).
    pub fn with_wind(mut self, amount: f32) -> Self {
        self.wind = if amount.is_nan() { 0.0 } else { amount.clamp(0.0, 4.0) };
        self
    }

    /// Fine color and relief repeated `tiling` times over one repeat of the base texture.
    pub fn with_detail(mut self, color: Option<TextureId>, normal: Option<TextureId>, tiling: f32) -> Self {
        self.detail_map = color;
        self.detail_normal_map = normal;
        self.detail_tiling = if tiling.is_finite() { tiling.clamp(0.01, 1000.0) } else { default_detail_tiling() };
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

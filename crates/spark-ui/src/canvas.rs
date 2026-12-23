//! Immediate-mode 2D drawing: shapes, sprites and text on top of (or inside) the 3D scene.
//!
//! Coordinates are *virtual pixels*: origin top-left, X right, Y down (like CSS / canvas / Love2D).
//! The screen is [`Canvas::virtual_height`] units tall (default 720) and as wide as the window
//! aspect requires, so a game looks the same at any resolution. Everything drawn is cleared at the
//! start of the next frame.
//!
//! Two layers: [`Layer::Ui`] (default) is drawn crisp at full resolution after the post passes;
//! [`Layer::Scene`] is drawn into the 3D image at the internal resolution, before the post passes
//! (use it for pixel-art 2D games).

use bytemuck::{Pod, Zeroable};
use glam::{Affine2, Vec2};

use crate::distance::{FIELD_PX, SPREAD};
use crate::shape::{BoxLook, MAX_BLUR, MAX_SHAPES, ShapeKind, ShapeRecord, TextLook, fit_radius};
use crate::text::{FontId, Fonts, MAX_GLYPH_PX, wrap_lines};
use spark_types::Color;
use spark_types::TextureId;

/// Default virtual screen height.
pub const DEFAULT_VIRTUAL_HEIGHT: f32 = 720.0;

/// Most 2D lights one frame can hold (a light is data, not a draw call).
pub const MAX_LIGHTS_2D: usize = 64;
/// Most occluder line segments one frame can hold; extras are ignored.
pub const MAX_OCCLUDERS_2D: usize = 4096;

/// One 2D vertex. `pos` in virtual pixels, `color` in linear RGBA.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Vertex2D {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    /// Index in [`Canvas::shapes`]; 0 = plain color and texture.
    pub shape: u32,
}

/// What a batch samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanvasTexture {
    /// Plain color (shapes).
    White,
    Texture(TextureId),
    /// The glyph atlas of [`Fonts`].
    Glyphs,
    /// The picture already on the screen, blurred by this many real pixels.
    Backdrop(u8),
    /// Particles worked out by the graphics card: a number in [`Canvas::particle_draws`]. The three vertices of the
    /// batch only hold its place among the others.
    Particles(u32),
}

/// Particles born one after another under the same settings, as the canvas shader reads them (`struct Run`). The place,
/// size and color of a particle follow from its number and its age alone.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ParticleRun {
    /// Where the emitter was at the first birth, and how far it went until the next one.
    pub place: [f32; 4],
    /// Age of the first particle, time between two births, shortest and longest life (s).
    pub time: [f32; 4],
    /// Lowest and highest speed, direction and half cone (radians).
    pub speed: [f32; 4],
    /// Gravity, drag, radius of the emitter.
    pub force: [f32; 4],
    /// Size at birth and death; lowest and highest angle at birth.
    pub size: [f32; 4],
    /// Colors at birth and death, sRGB.
    pub color: [[f32; 4]; 2],
    /// Lowest and highest turning speed.
    pub spin: [f32; 2],
    /// Seed, number of the first particle.
    pub seed: u32,
    pub first: u32,
    /// How many there are, and the vertex that stands for their place in the picture (set by the renderer).
    pub count: u32,
    pub vertex: u32,
    pub pad: [u32; 2],
}

/// Runs drawn together: a range of [`Canvas::particle_runs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParticleDraw {
    pub texture: Option<TextureId>,
    pub additive: bool,
    pub start: u32,
    pub count: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layer {
    /// Inside the 3D image: internal resolution, goes through the post passes.
    Scene,
    /// On top of everything at full resolution (HUD, menus, text).
    #[default]
    Ui,
}

impl Layer {
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "ui" | "hud" | "overlay" => Some(Self::Ui),
            "scene" | "world" | "game" => Some(Self::Scene),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Scene => "scene",
            Self::Ui => "ui",
        }
    }
}

/// Consecutive triangles that share a texture and filter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Batch {
    pub texture: CanvasTexture,
    pub nearest: bool,
    /// First vertex and vertex count (triangle list) in [`LayerData::vertices`].
    pub start: u32,
    pub count: u32,
}

#[derive(Clone, Debug, Default)]
pub struct LayerData {
    pub vertices: Vec<Vertex2D>,
    pub batches: Vec<Batch>,
}

impl LayerData {
    pub fn is_empty(&self) -> bool {
        self.vertices.is_empty()
    }
}

/// One 2D light of the current frame. It lights the shapes, sprites and tiles drawn after it on its layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light2d {
    /// Center in the space of the draw calls that follow (virtual pixels / world units), like a `draw.*` position.
    pub position: Vec2,
    /// Light color.
    pub color: Color,
    /// Overall strength; 1 lights a white surface fully at the center.
    pub energy: f32,
    /// Reach in virtual pixels: nothing beyond it is lit.
    pub radius: f32,
    /// How fast the light fades from the center to `radius`: 1 = linear, 2 = quadratic.
    pub falloff: f32,
    /// Occluders (tile map solid cells, 2D bodies) cast shadows from this light.
    pub shadows: bool,
    /// Width of the shadow edge in virtual pixels (0 = hard).
    pub soft: f32,
    /// The 2D layer the light belongs to.
    pub layer: Layer,
    /// First vertex of its layer that the light reaches (set when it is added): the GPU lights only draws after it.
    pub at: u32,
}

impl Default for Light2d {
    fn default() -> Self {
        Self {
            position: Vec2::ZERO,
            color: Color::WHITE,
            energy: 1.0,
            radius: 256.0,
            falloff: 1.0,
            shadows: false,
            soft: 0.0,
            layer: Layer::Ui,
            at: 0,
        }
    }
}

/// A vertex before clipping: the color is linear and unlit.
#[derive(Clone, Copy, Debug)]
struct RawVertex2D {
    pos: Vec2,
    uv: Vec2,
    base: [f32; 4],
    shape: u32,
}

/// Which point of a shape / sprite / text block sits at the given position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Align {
    /// 0 = left, 0.5 = center, 1 = right.
    pub x: f32,
    /// 0 = top, 0.5 = center, 1 = bottom.
    pub y: f32,
}

impl Align {
    pub const TOP_LEFT: Align = Align { x: 0.0, y: 0.0 };
    pub const CENTER: Align = Align { x: 0.5, y: 0.5 };
    pub const NAMES: &'static [&'static str] =
        &["topleft", "top", "topright", "left", "center", "right", "bottomleft", "bottom", "bottomright"];

    /// `"topleft"`, `"top"`, `"center"`, `"bottomright"`, ... (`-`, `_` and spaces are ignored).
    pub fn parse(name: &str) -> Option<Self> {
        let n: String = name.chars().filter(|c| !matches!(c, '-' | '_' | ' ')).collect::<String>().to_ascii_lowercase();
        let (x, y) = match n.as_str() {
            "topleft" | "lefttop" => (0.0, 0.0),
            "top" | "topcenter" => (0.5, 0.0),
            "topright" | "righttop" => (1.0, 0.0),
            "left" | "centerleft" | "leftcenter" => (0.0, 0.5),
            "center" | "middle" => (0.5, 0.5),
            "right" | "centerright" | "rightcenter" => (1.0, 0.5),
            "bottomleft" | "leftbottom" => (0.0, 1.0),
            "bottom" | "bottomcenter" => (0.5, 1.0),
            "bottomright" | "rightbottom" => (1.0, 1.0),
            _ => return None,
        };
        Some(Align { x, y })
    }
}

/// Options for [`Canvas::sprite`].
#[derive(Clone, Copy, Debug)]
pub struct SpriteParams {
    /// Drawn size in virtual pixels. Default: the region size in texture pixels.
    pub size: Option<Vec2>,
    pub scale: Vec2,
    /// Radians, clockwise on screen, around the aligned point.
    pub rotation: f32,
    pub color: Color,
    pub align: Align,
    pub flip_x: bool,
    pub flip_y: bool,
    /// Part of the texture in pixels: x, y, w, h. Default: whole texture.
    pub region: Option<[f32; 4]>,
    /// Override the canvas default filter.
    pub nearest: Option<bool>,
}

impl Default for SpriteParams {
    fn default() -> Self {
        Self {
            size: None,
            scale: Vec2::ONE,
            rotation: 0.0,
            color: Color::WHITE,
            align: Align::CENTER,
            flip_x: false,
            flip_y: false,
            region: None,
            nearest: None,
        }
    }
}

/// Options for [`Canvas::text`].
#[derive(Clone, Copy, Debug)]
pub struct TextParams {
    /// Font size in virtual pixels.
    pub size: f32,
    pub color: Color,
    /// Which point of the text block sits at the position; lines are aligned the same way horizontally.
    pub align: Align,
    pub font: FontId,
    /// Wrap lines to this width (virtual pixels).
    pub width: Option<f32>,
    /// Line spacing multiplier.
    pub line_height: f32,
    pub look: TextLook,
}

impl Default for TextParams {
    fn default() -> Self {
        Self {
            size: 24.0,
            color: Color::WHITE,
            align: Align::TOP_LEFT,
            font: FontId::DEFAULT,
            width: None,
            line_height: 1.0,
            look: TextLook::default(),
        }
    }
}

/// A picture drawn into a texture this frame (a screen in the 3D world, a minimap).
#[derive(Clone, Debug)]
pub struct Surface {
    /// A render target of the asset store.
    pub texture: TextureId,
    /// Its size in virtual pixels: the space of its vertices.
    pub size: Vec2,
    pub background: Color,
    pub data: LayerData,
}

/// What the screen was drawing when a surface began.
#[derive(Debug)]
struct SurfaceScope {
    pixels: (u32, u32),
    size: Vec2,
    stack: Vec<Affine2>,
    transform: Affine2,
    clip: Option<[f32; 4]>,
    layer: Layer,
    on_top: bool,
}

/// Options for [`Canvas::nine_slice`].
#[derive(Clone, Copy, Debug)]
pub struct NineSlice {
    /// Width of the frame in texture pixels: left, top, right, bottom.
    pub border: [f32; 4],
    /// Drawn size of one texture pixel.
    pub scale: f32,
    pub color: Color,
    /// Repeats the edges and the middle instead of stretching them.
    pub tile: bool,
    /// Draws the middle.
    pub fill: bool,
    /// Part of the texture in pixels: x, y, w, h. Default: whole texture.
    pub region: Option<[f32; 4]>,
    pub nearest: Option<bool>,
}

impl Default for NineSlice {
    fn default() -> Self {
        Self { border: [0.0; 4], scale: 1.0, color: Color::WHITE, tile: false, fill: true, region: None, nearest: None }
    }
}

/// The 2D drawing surface of a [`World`](crate::World).
#[derive(Debug)]
pub struct Canvas {
    /// Height of the screen in virtual pixels (width follows the aspect ratio). `<= 0` = real pixels.
    pub virtual_height: f32,
    /// Default sprite filter: nearest (pixel art) or linear (smooth).
    pub nearest: bool,
    pub fonts: Fonts,
    output: (u32, u32),
    internal: (u32, u32),
    layer: Layer,
    transform: Affine2,
    stack: Vec<Affine2>,
    layers: [LayerData; 2],
    /// Drawn over the rest of the "ui" layer (tooltips, a dragged icon): joined to it at the end of the frame.
    top: LayerData,
    on_top: bool,
    /// Pictures drawn into textures this frame, and the one being drawn.
    surfaces: Vec<Surface>,
    surface: Option<SurfaceScope>,
    /// Looks of the boxes and text of this frame; the first is the plain one.
    shapes: Vec<ShapeRecord>,
    particle_runs: Vec<ParticleRun>,
    particle_draws: Vec<ParticleDraw>,
    /// 2D lights added this frame, in draw order (see [`Canvas::add_light`]).
    lights: Vec<Light2d>,
    /// Occluder line segments of this frame in screen space (see [`Canvas::add_occluders`]).
    occluders: Vec<[Vec2; 2]>,
    /// Color every 2D shape starts from (`screen.ambient`); white leaves colors unchanged.
    ambient: Color,
    /// Nothing is drawn outside (virtual pixels, before the transform of later draws): left, top, right, bottom.
    clip: Option<[f32; 4]>,
    /// Strings drawn with [`Canvas::text`] in the frame being drawn (`texts`) / in the last completed frame (`last_texts`).
    texts: Vec<String>,
    last_texts: Vec<String>,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            virtual_height: DEFAULT_VIRTUAL_HEIGHT,
            nearest: false,
            fonts: Fonts::new(),
            output: (1280, 720),
            internal: (1280, 720),
            layer: Layer::Ui,
            transform: Affine2::IDENTITY,
            stack: Vec::new(),
            layers: Default::default(),
            top: LayerData::default(),
            on_top: false,
            surfaces: Vec::new(),
            surface: None,
            shapes: vec![ShapeRecord::default()],
            particle_runs: Vec::new(),
            particle_draws: Vec::new(),
            lights: Vec::new(),
            occluders: Vec::new(),
            ambient: Color::WHITE,
            clip: None,
            texts: Vec::new(),
            last_texts: Vec::new(),
        }
    }
}

impl Canvas {
    pub fn new() -> Self {
        Self::default()
    }

    /// Window / screenshot size in real pixels (set by the app every frame).
    pub fn set_output_size(&mut self, width: u32, height: u32) {
        self.output = (width.max(1), height.max(1));
    }

    pub fn output_size(&self) -> (u32, u32) {
        self.output
    }

    /// Clears all drawing. `internal` = size of the 3D image (internal resolution) for [`Layer::Scene`] text.
    pub fn begin_frame(&mut self, internal: (u32, u32)) {
        self.internal = (internal.0.max(1), internal.1.max(1));
        for l in &mut self.layers {
            l.vertices.clear();
            l.batches.clear();
        }
        self.transform = Affine2::IDENTITY;
        self.top.vertices.clear();
        self.top.batches.clear();
        self.on_top = false;
        self.surfaces.clear();
        self.surface = None;
        self.shapes.truncate(1);
        self.particle_runs.clear();
        self.particle_draws.clear();
        self.stack.clear();
        self.clip = None;
        self.layer = Layer::Ui;
        self.lights.clear();
        self.occluders.clear();
        self.ambient = Color::WHITE;
        self.fonts.begin_frame();
        self.last_texts = std::mem::take(&mut self.texts);
    }

    /// Every string drawn in the last completed frame, in draw order (both layers). Scripts and timers run before
    /// `render()` in a frame, so this is what the player saw just before: scenario tests read it (`test.texts()`).
    pub fn drawn_texts(&self) -> &[String] {
        &self.last_texts
    }

    /// Text of this frame after drawing. Inspection and a screenshot must describe the same frame.
    pub fn visible_texts(&self) -> &[String] {
        &self.texts
    }

    /// Settings back to defaults (hot reload). Keeps loaded fonts.
    pub fn reset(&mut self) {
        self.virtual_height = DEFAULT_VIRTUAL_HEIGHT;
        self.nearest = false;
        self.fonts.set_fallbacks(Vec::new());
        let internal = self.internal;
        self.begin_frame(internal);
    }

    fn height(&self) -> f32 {
        if let Some(s) = &self.surface {
            return s.size.y;
        }
        if self.virtual_height > 0.0 { self.virtual_height } else { self.output.1 as f32 }
    }

    /// Screen size in virtual pixels.
    pub fn size(&self) -> Vec2 {
        if let Some(s) = &self.surface {
            return s.size;
        }
        let h = self.height();
        Vec2::new(h * self.output.0 as f32 / self.output.1 as f32, h)
    }

    /// Real pixels per virtual pixel.
    pub fn scale(&self) -> f32 {
        self.target().1 as f32 / self.height()
    }

    /// Physical pixels per virtual pixel on the currently selected drawing layer.
    pub fn layer_pixel_scale(&self) -> Vec2 {
        let (width, height) = self.target();
        Vec2::new(width as f32, height as f32) / self.size()
    }

    /// Window pixel position (e.g. the mouse) -> virtual pixels.
    pub fn to_virtual(&self, pixels: Vec2) -> Vec2 {
        pixels / self.scale()
    }

    pub fn layer(&self) -> Layer {
        self.layer
    }

    pub fn set_layer(&mut self, layer: Layer) {
        self.layer = layer;
    }

    pub fn layer_data(&self, layer: Layer) -> &LayerData {
        &self.layers[layer as usize]
    }

    pub fn is_empty(&self) -> bool {
        self.layers.iter().all(LayerData::is_empty) && self.surfaces.iter().all(|s| s.data.is_empty())
    }

    /// Looks of this frame's boxes, by [`Vertex2D::shape`].
    pub fn shapes(&self) -> &[ShapeRecord] {
        &self.shapes
    }

    pub fn particle_runs(&self) -> &[ParticleRun] {
        &self.particle_runs
    }

    pub fn particle_draws(&self) -> &[ParticleDraw] {
        &self.particle_draws
    }

    /// Particles that the graphics card moves by itself, on the current layer. Their places are virtual pixels; the
    /// transform does not reach them.
    pub fn particles(&mut self, texture: Option<TextureId>, additive: bool, runs: impl IntoIterator<Item = ParticleRun>) {
        let start = self.particle_runs.len() as u32;
        self.particle_runs.extend(runs);
        let count = self.particle_runs.len() as u32 - start;
        if count > 0 {
            self.particle_draws.push(ParticleDraw { texture, additive, start, count });
            let place = self.raw_vertex_linear(Vec2::ZERO, Vec2::ZERO, [0.0; 4]);
            let clip = self.clip.take();
            self.emit(CanvasTexture::Particles(self.particle_draws.len() as u32 - 1), self.nearest, &[place; 3]);
            self.clip = clip;
        }
    }

    /// Pictures drawn into textures this frame.
    pub fn surfaces(&self) -> &[Surface] {
        &self.surfaces
    }

    /// Size in real pixels of the picture being drawn into.
    fn target(&self) -> (u32, u32) {
        match (&self.surface, self.layer) {
            (Some(s), _) => s.pixels,
            (None, Layer::Ui) => self.output,
            (None, Layer::Scene) => self.internal,
        }
    }

    /// Inside [`Canvas::begin_surface`].
    pub fn in_surface(&self) -> bool {
        self.surface.is_some()
    }

    /// Draws into a texture until [`Canvas::end_surface`]: `size` is its size in virtual pixels, `pixels` in texels.
    /// Text drawn into it is as sharp as the texture allows. False inside another surface.
    pub fn begin_surface(&mut self, texture: TextureId, pixels: (u32, u32), size: Vec2, background: Color) -> bool {
        if self.surface.is_some() {
            return false;
        }
        self.surfaces.push(Surface { texture, size, background, data: LayerData::default() });
        let stack = std::mem::take(&mut self.stack);
        let transform = std::mem::replace(&mut self.transform, Affine2::IDENTITY);
        self.surface =
            Some(SurfaceScope { pixels, size, stack, transform, clip: self.clip.take(), layer: self.layer, on_top: self.on_top });
        self.on_top = false;
        true
    }

    /// Back to the screen, with the transform and clip it had.
    pub fn end_surface(&mut self) {
        if let Some(s) = self.surface.take() {
            self.stack = s.stack;
            self.transform = s.transform;
            self.clip = s.clip;
            self.layer = s.layer;
            self.on_top = s.on_top;
        }
    }

    /// Draws over everything else of the "ui" layer until it is turned off again. Returns the previous state.
    pub fn set_on_top(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.on_top, on)
    }

    /// Ends the drawing of a frame: what was drawn on top joins the "ui" layer. Called by the frame runner.
    pub fn finish(&mut self) {
        let ui = &mut self.layers[Layer::Ui as usize];
        let base = ui.vertices.len() as u32;
        ui.vertices.append(&mut self.top.vertices);
        ui.batches.extend(self.top.batches.drain(..).map(|b| Batch { start: b.start + base, ..b }));
        self.on_top = false;
    }

    // ---- transform stack ------------------------------------------------------------------

    pub fn transform(&self) -> Affine2 {
        self.transform
    }

    /// Replaces the current transform (the push / pop stack is unchanged).
    pub fn set_transform(&mut self, t: Affine2) {
        self.transform = t;
    }

    pub fn push(&mut self) {
        self.stack.push(self.transform);
    }

    /// Restores the transform saved by the matching [`Canvas::push`]. Returns false if there was none.
    pub fn pop(&mut self) -> bool {
        match self.stack.pop() {
            Some(t) => {
                self.transform = t;
                true
            }
            None => false,
        }
    }

    pub fn stack_depth(&self) -> usize {
        self.stack.len()
    }

    pub fn translate(&mut self, offset: Vec2) {
        self.transform *= Affine2::from_translation(offset);
    }

    /// Radians, clockwise on screen.
    pub fn rotate(&mut self, angle: f32) {
        self.transform *= Affine2::from_angle(angle);
    }

    pub fn scale_by(&mut self, s: Vec2) {
        self.transform *= Affine2::from_scale(s);
    }

    /// Cuts everything drawn from now on to a rectangle of the screen (`[left, top, right, bottom]`, virtual pixels; the
    /// transform does not apply). `None` = the whole screen. Returns the clip that was set.
    pub fn set_clip(&mut self, clip: Option<[f32; 4]>) -> Option<[f32; 4]> {
        std::mem::replace(&mut self.clip, clip)
    }

    pub fn clip(&self) -> Option<[f32; 4]> {
        self.clip
    }

    // ---- 2D lighting ----------------------------------------------------------------------

    /// Color every 2D shape starts from (`screen.ambient`); white leaves colors unchanged.
    pub fn ambient(&self) -> Color {
        self.ambient
    }

    /// Sets the ambient color of the 2D canvas. The GPU applies it to every 2D draw of the frame, so the order of
    /// `screen.ambient` and the draw calls no longer matters.
    pub fn set_ambient(&mut self, color: Color) {
        self.ambient = color;
    }

    /// Adds a light of the current frame: it lights what is drawn after it on its layer. Position and reach are in the
    /// space of the draw calls that follow it, like a `draw.*` position.
    pub fn add_light(&mut self, mut light: Light2d) {
        // A picture in a texture is lit by the world it hangs in.
        if self.surface.is_some() || !light.position.is_finite() || !light.radius.is_finite() {
            return;
        }
        // The vertices are stored in screen space: the light follows the transform that is active when it is added.
        let zoom = self.transform.matrix2.determinant().abs().sqrt();
        light.position = self.transform.transform_point2(light.position);
        light.radius = (light.radius * zoom).max(0.0);
        light.soft = (light.soft * zoom).max(0.0);
        light.at = self.layers[light.layer as usize].vertices.len() as u32;
        if self.lights.len() < MAX_LIGHTS_2D {
            self.lights.push(light);
        }
    }

    /// True when a light of this frame casts shadows from the registered occluders.
    pub fn has_shadow_lights(&self) -> bool {
        self.lights.iter().any(|l| l.shadows)
    }

    /// True when this frame already has occluders, so a second shadow light does not add the same bodies twice.
    pub fn has_occluders(&self) -> bool {
        !self.occluders.is_empty()
    }

    /// Adds line segments that block shadow lights, in the space of the draws that follow (tile edges, body outlines).
    /// Extra segments beyond [`MAX_OCCLUDERS_2D`] are ignored, and a shadow light's reach is still capped by its radius.
    pub fn add_occluders(&mut self, segments: &[[Vec2; 2]]) {
        for &[a, b] in segments {
            if self.occluders.len() >= MAX_OCCLUDERS_2D {
                break;
            }
            if !a.is_finite() || !b.is_finite() {
                continue;
            }
            self.occluders.push([self.transform.transform_point2(a), self.transform.transform_point2(b)]);
        }
    }

    pub fn add_occluder(&mut self, a: Vec2, b: Vec2) {
        self.add_occluders(&[[a, b]]);
    }

    /// Adds the four edges of an axis-aligned rectangle as occluders.
    pub fn add_occluder_rect(&mut self, min: Vec2, max: Vec2) {
        let (br, tl) = (Vec2::new(max.x, min.y), Vec2::new(min.x, max.y));
        self.add_occluders(&[[min, br], [br, max], [max, tl], [tl, min]]);
    }

    /// The lights of this frame, in draw order (the GPU applies them per pixel).
    pub fn lights(&self) -> &[Light2d] {
        &self.lights
    }

    /// The occluder segments of this frame, in screen space (the GPU builds the shadow maps from them).
    pub fn occluders(&self) -> &[[Vec2; 2]] {
        &self.occluders
    }

    // ---- primitives -----------------------------------------------------------------------

    /// A vertex whose color is already linear: a quad converts its one color once instead of once per corner, and
    /// `Color::to_linear` does three `powf` calls (a tilemap emits tens of thousands of vertices a frame).
    fn raw_vertex_linear(&self, p: Vec2, uv: Vec2, base: [f32; 4]) -> RawVertex2D {
        RawVertex2D { pos: self.transform.transform_point2(p), uv, base, shape: 0 }
    }

    fn emit(&mut self, texture: CanvasTexture, nearest: bool, raw: &[RawVertex2D]) {
        if raw.is_empty() {
            return;
        }
        let clipped;
        let raw = match self.clip {
            Some(clip) if raw.iter().any(|v| !inside(v.pos.to_array(), clip)) => {
                clipped = clip_raw(raw, clip);
                if clipped.is_empty() {
                    return;
                }
                clipped.as_slice()
            }
            _ => raw,
        };
        let data = match self.surfaces.last_mut() {
            Some(s) if self.surface.is_some() => &mut s.data,
            _ if self.on_top && self.layer == Layer::Ui => &mut self.top,
            _ => &mut self.layers[self.layer as usize],
        };
        let start = data.vertices.len() as u32;
        // Straight into the layer's buffer: a tilemap emits thousands of quads a frame, and a scratch `Vec` per quad
        // costs more than the vertex math itself.
        data.vertices.extend(raw.iter().map(|v| Vertex2D { pos: v.pos.to_array(), uv: v.uv.to_array(), color: v.base, shape: v.shape }));
        let count = data.vertices.len() as u32 - start;
        match data.batches.last_mut() {
            Some(b) if b.texture == texture && b.nearest == nearest => b.count += count,
            _ => data.batches.push(Batch { texture, nearest, start, count }),
        }
    }

    /// A textured quad; corners in order top-left, top-right, bottom-right, bottom-left. Lighting is per pixel on the
    /// GPU, so the quad stays two triangles whatever the layer.
    pub fn quad(&mut self, p: [Vec2; 4], uv: [Vec2; 4], color: Color, texture: CanvasTexture, nearest: bool) {
        self.flat_quad(p, uv, color, texture, nearest);
    }

    /// A quad as two triangles, whatever the layer.
    fn flat_quad(&mut self, p: [Vec2; 4], uv: [Vec2; 4], color: Color, texture: CanvasTexture, nearest: bool) {
        self.quad_linear(p, uv, color.to_linear(), texture, nearest);
    }

    /// A textured quad whose color is already linear: a tilemap shares one tint across thousands of tiles, so it
    /// converts that tint once instead of once per tile.
    pub fn quad_linear(&mut self, p: [Vec2; 4], uv: [Vec2; 4], base: [f32; 4], texture: CanvasTexture, nearest: bool) {
        let raw = [0, 1, 2, 0, 2, 3].map(|i| self.raw_vertex_linear(p[i], uv[i], base));
        self.emit(texture, nearest, &raw);
    }

    /// Untextured triangles (every 3 points = one triangle).
    pub fn triangles(&mut self, points: &[Vec2], color: Color) {
        let base = color.to_linear();
        let raw: Vec<RawVertex2D> = points[..points.len() / 3 * 3].iter().map(|p| self.raw_vertex_linear(*p, Vec2::ZERO, base)).collect();
        self.emit(CanvasTexture::White, false, &raw);
    }

    fn aligned(pos: Vec2, size: Vec2, align: Align) -> Vec2 {
        pos - size * Vec2::new(align.x, align.y)
    }

    /// Filled rectangle.
    pub fn rect(&mut self, pos: Vec2, size: Vec2, color: Color, align: Align) {
        let tl = Self::aligned(pos, size, align);
        let br = tl + size;
        let z = Vec2::ZERO;
        self.quad([tl, Vec2::new(br.x, tl.y), br, Vec2::new(tl.x, br.y)], [z; 4], color, CanvasTexture::White, false);
    }

    /// Keeps a look for the vertices that follow; 0 when the frame holds too many.
    fn add_shape(&mut self, record: ShapeRecord) -> u32 {
        if self.shapes.last() == Some(&record) {
            return self.shapes.len() as u32 - 1;
        }
        if self.shapes.len() >= MAX_SHAPES {
            return 0;
        }
        self.shapes.push(record);
        self.shapes.len() as u32 - 1
    }

    /// A quad around `center` whose fragments know their place in the box; `grow` leaves room for a soft edge.
    fn shaped_quad(&mut self, center: Vec2, half: Vec2, grow: f32, base: [f32; 4], (texture, nearest): (CanvasTexture, bool), shape: u32) {
        let h = half + Vec2::splat(grow);
        let local = [-h, Vec2::new(h.x, -h.y), h, Vec2::new(-h.x, h.y)];
        let raw = [0, 1, 2, 0, 2, 3].map(|i| RawVertex2D { shape, ..self.raw_vertex_linear(center + local[i], local[i], base) });
        self.emit(texture, nearest, &raw);
    }

    /// A box with rounded corners, a border, a gradient, a shadow or a blurred background. `texture` fills it with a
    /// picture, tinted by `color`: its region is left, top, width, height in 0..1.
    pub fn shaped_rect(
        &mut self,
        pos: Vec2,
        size: Vec2,
        color: Color,
        align: Align,
        look: &BoxLook,
        texture: Option<(TextureId, [f32; 4], bool)>,
    ) {
        if look.is_plain() && texture.is_none() {
            return self.rect(pos, size, color, align);
        }
        if !(size.x > 0.0 && size.y > 0.0) {
            return;
        }
        let half = size * 0.5;
        let center = Self::aligned(pos, size, align) + half;
        let radius = fit_radius(look.radius, half);
        // One real pixel on each side: the edge is smoothed over it.
        let pixel = 1.0 / (self.scale() * self.transform.matrix2.determinant().abs().sqrt()).max(1e-3);
        if let Some(s) = look.shadow.filter(|s| s.color.a > 0.0) {
            let blur = s.blur.max(0.0);
            let grown = (half + Vec2::splat(s.spread)).max(Vec2::splat(0.01));
            let shape = self.add_shape(ShapeRecord {
                half: grown.to_array(),
                soft: blur.max(pixel),
                kind: ShapeKind::Shadow as u32,
                radius: fit_radius(radius.map(|r| if r > 0.0 { r + s.spread } else { 0.0 }), grown),
                area: [s.offset.x, s.offset.y, half.x, half.y],
                extra: radius,
                ..Default::default()
            });
            if shape != 0 {
                self.shaped_quad(center + s.offset, grown, blur + pixel, s.color.to_linear(), (CanvasTexture::White, false), shape);
            }
        }
        if look.blur > 0.0 {
            let shape = self.add_shape(ShapeRecord {
                half: half.to_array(),
                soft: pixel,
                kind: ShapeKind::Backdrop as u32,
                radius,
                ..Default::default()
            });
            let level = (look.blur / pixel).clamp(1.0, MAX_BLUR) as u8;
            // Only the screen has a picture behind it: elsewhere the fill alone is drawn.
            if shape != 0 && self.surface.is_none() && self.layer == Layer::Ui {
                self.shaped_quad(center, half, pixel, [1.0; 4], (CanvasTexture::Backdrop(level), false), shape);
            }
        }
        let (gradient, direction, fill2) = match look.gradient {
            Some(g) => (if g.radial { 2.0 } else { 1.0 }, Vec2::from_angle(g.angle).to_array(), g.to.to_linear()),
            None => (0.0, [1.0, 0.0], [0.0; 4]),
        };
        let (border_width, border) = look.border.map_or((0.0, [0.0; 4]), |(w, c)| (w.max(0.0), c.to_linear()));
        let (texture, area, nearest) = match texture {
            Some((id, area, nearest)) => (CanvasTexture::Texture(id), area, nearest),
            None => (CanvasTexture::White, [0.0, 0.0, 1.0, 1.0], false),
        };
        let shape = self.add_shape(ShapeRecord {
            half: half.to_array(),
            soft: pixel,
            kind: ShapeKind::Box as u32,
            radius,
            fill2,
            border,
            gradient,
            direction,
            border_width,
            area,
            extra: [0.0; 4],
        });
        if shape == 0 {
            return self.rect(pos, size, color, align);
        }
        self.shaped_quad(center, half, pixel, color.to_linear(), (texture, nearest), shape);
    }

    /// Stretches a picture over a box without stretching its frame: the corners keep their size, the edges stretch
    /// (or repeat) along one side and the middle along both. `border` is left, top, right, bottom in texture pixels,
    /// drawn `scale` times as large.
    pub fn nine_slice(&mut self, texture: TextureId, texture_size: (u32, u32), pos: Vec2, size: Vec2, p: &NineSlice) {
        if !(size.x > 0.0 && size.y > 0.0) {
            return;
        }
        let (tw, th) = (texture_size.0.max(1) as f32, texture_size.1.max(1) as f32);
        let [rx, ry, rw, rh] = p.region.unwrap_or([0.0, 0.0, tw, th]);
        let nearest = p.nearest.unwrap_or(self.nearest);
        let base = p.color.to_linear();
        // Cut positions along one side: on the box and in the texture. A box smaller than its frame squeezes it.
        let cuts = |start: f32, length: f32, from: f32, region: f32, a: f32, b: f32| {
            let (a, b) = (a.clamp(0.0, region), b.clamp(0.0, region));
            let b = b.min(region - a);
            let (mut da, mut db) = (a * p.scale, b * p.scale);
            if da + db > length {
                let k = length / (da + db);
                (da, db) = (da * k, db * k);
            }
            ([start, start + da, start + length - db, start + length], [from, from + a, from + region - b, from + region])
        };
        let (xs, us) = cuts(pos.x, size.x, rx, rw, p.border[0], p.border[2]);
        let (ys, vs) = cuts(pos.y, size.y, ry, rh, p.border[1], p.border[3]);
        // Pieces of one side: the middle one repeats when asked, cut at the end.
        let pieces = |d: &[f32; 4], t: &[f32; 4], i: usize| -> Vec<[f32; 4]> {
            let (from, to, a, b) = (d[i], d[i + 1], t[i], t[i + 1]);
            let step = (b - a) * p.scale;
            if to <= from || b <= a {
                return Vec::new();
            }
            if i != 1 || !p.tile || step < 1.0 || (to - from) / step > 256.0 {
                return vec![[from, to, a, b]];
            }
            let mut out = Vec::new();
            let mut at = from;
            while at < to - 1e-3 {
                let end = (at + step).min(to);
                out.push([at, end, a, a + (end - at) / p.scale]);
                at = end;
            }
            out
        };
        for row in 0..3 {
            for column in 0..3 {
                if row == 1 && column == 1 && !p.fill {
                    continue;
                }
                let across = pieces(&xs, &us, column);
                for [y0, y1, v0, v1] in pieces(&ys, &vs, row) {
                    for &[x0, x1, u0, u1] in &across {
                        self.quad_linear(
                            [Vec2::new(x0, y0), Vec2::new(x1, y0), Vec2::new(x1, y1), Vec2::new(x0, y1)],
                            [
                                Vec2::new(u0 / tw, v0 / th),
                                Vec2::new(u1 / tw, v0 / th),
                                Vec2::new(u1 / tw, v1 / th),
                                Vec2::new(u0 / tw, v1 / th),
                            ],
                            base,
                            CanvasTexture::Texture(texture),
                            nearest,
                        );
                    }
                }
            }
        }
    }

    /// Rectangle outline, `thickness` drawn inside the rectangle.
    pub fn rect_line(&mut self, pos: Vec2, size: Vec2, thickness: f32, color: Color, align: Align) {
        let tl = Self::aligned(pos, size, align);
        let t = thickness.min(size.x / 2.0).min(size.y / 2.0).max(0.0);
        let a = Align::TOP_LEFT;
        self.rect(tl, Vec2::new(size.x, t), color, a);
        self.rect(Vec2::new(tl.x, tl.y + size.y - t), Vec2::new(size.x, t), color, a);
        self.rect(Vec2::new(tl.x, tl.y + t), Vec2::new(t, size.y - 2.0 * t), color, a);
        self.rect(Vec2::new(tl.x + size.x - t, tl.y + t), Vec2::new(t, size.y - 2.0 * t), color, a);
    }

    fn segments(&self, radius: f32) -> usize {
        let px = radius * self.scale() * self.transform.matrix2.determinant().abs().sqrt();
        (px * 0.75).clamp(12.0, 128.0) as usize
    }

    pub fn circle(&mut self, center: Vec2, radius: f32, color: Color) {
        let n = self.segments(radius);
        let mut pts = Vec::with_capacity(n * 3);
        for i in 0..n {
            let a0 = i as f32 / n as f32 * std::f32::consts::TAU;
            let a1 = (i + 1) as f32 / n as f32 * std::f32::consts::TAU;
            pts.extend([center, center + Vec2::from_angle(a0) * radius, center + Vec2::from_angle(a1) * radius]);
        }
        self.triangles(&pts, color);
    }

    /// Circle outline, `thickness` drawn inside the radius.
    pub fn circle_line(&mut self, center: Vec2, radius: f32, thickness: f32, color: Color) {
        let n = self.segments(radius);
        let inner = (radius - thickness).max(0.0);
        let mut pts = Vec::with_capacity(n * 6);
        for i in 0..n {
            let d0 = Vec2::from_angle(i as f32 / n as f32 * std::f32::consts::TAU);
            let d1 = Vec2::from_angle((i + 1) as f32 / n as f32 * std::f32::consts::TAU);
            let (o0, o1, i0, i1) = (center + d0 * radius, center + d1 * radius, center + d0 * inner, center + d1 * inner);
            pts.extend([o0, o1, i1, o0, i1, i0]);
        }
        self.triangles(&pts, color);
    }

    /// Filled convex polygon (points in order, either winding).
    pub fn polygon(&mut self, points: &[Vec2], color: Color) {
        if points.len() < 3 {
            return;
        }
        let mut tris = Vec::with_capacity((points.len() - 2) * 3);
        for i in 1..points.len() - 1 {
            tris.extend([points[0], points[i], points[i + 1]]);
        }
        self.triangles(&tris, color);
    }

    /// Closed outline through the points.
    pub fn polygon_line(&mut self, points: &[Vec2], width: f32, color: Color) {
        for i in 0..points.len() {
            self.line(points[i], points[(i + 1) % points.len()], width, color);
        }
    }

    pub fn line(&mut self, a: Vec2, b: Vec2, width: f32, color: Color) {
        let d = b - a;
        if d.length_squared() < 1e-12 {
            return;
        }
        let n = d.perp().normalize() * (width * 0.5);
        self.triangles(&[a + n, b + n, b - n, a + n, b - n, a - n], color);
    }

    /// Draws a texture. `texture_size` = full texture size in pixels.
    pub fn sprite(&mut self, texture: TextureId, texture_size: (u32, u32), pos: Vec2, p: &SpriteParams) {
        let (tw, th) = (texture_size.0.max(1) as f32, texture_size.1.max(1) as f32);
        let [rx, ry, rw, rh] = p.region.unwrap_or([0.0, 0.0, tw, th]);
        let size = p.size.unwrap_or(Vec2::new(rw, rh)) * p.scale;
        let tl = -size * Vec2::new(p.align.x, p.align.y);
        let corners = [tl, tl + Vec2::new(size.x, 0.0), tl + size, tl + Vec2::new(0.0, size.y)];
        let rot = Affine2::from_angle_translation(p.rotation, pos);
        let corners = corners.map(|c| rot.transform_point2(c));
        let (mut u0, mut u1) = (rx / tw, (rx + rw) / tw);
        let (mut v0, mut v1) = (ry / th, (ry + rh) / th);
        if p.flip_x {
            std::mem::swap(&mut u0, &mut u1);
        }
        if p.flip_y {
            std::mem::swap(&mut v0, &mut v1);
        }
        let uv = [Vec2::new(u0, v0), Vec2::new(u1, v0), Vec2::new(u1, v1), Vec2::new(u0, v1)];
        let nearest = p.nearest.unwrap_or(self.nearest);
        self.quad(corners, uv, p.color, CanvasTexture::Texture(texture), nearest);
    }

    /// Raster pixel size + raster pixels per virtual pixel for text at `size` on the current layer.
    fn text_raster(&self, size: f32) -> (u16, f32) {
        let target_h = self.target().1 as f32;
        let zoom = self.transform.matrix2.determinant().abs().sqrt().max(1e-3);
        let px = (size * target_h / self.height() * zoom).round().clamp(1.0, MAX_GLYPH_PX as f32);
        (px as u16, px / size.max(1e-3))
    }

    fn line_width(&mut self, line: &str, font: FontId, px: u16, k: f32) -> f32 {
        if !line.is_ascii() {
            return self.fonts.shape(line, font, px).width / k;
        }
        let mut w = 0.0;
        let mut prev = None;
        for ch in line.chars() {
            if let Some(p) = prev {
                w += self.fonts.kern(font, p, ch, px);
            }
            w += self.fonts.glyph(font, ch, px).advance;
            prev = Some(ch);
        }
        w / k
    }

    /// Raster size of a text block: glyphs from a distance field have one size and are scaled to any other.
    fn raster(&self, p: &TextParams) -> (u16, f32) {
        let size = p.size.max(1.0);
        if p.look.is_plain() { self.text_raster(size) } else { (FIELD_PX, f32::from(FIELD_PX) / size) }
    }

    fn layout(&mut self, text: &str, p: &TextParams) -> (Vec<(String, f32)>, Vec2, u16, f32) {
        let (px, k) = self.raster(p);
        let lines = wrap_lines(text, p.width, |s| self.line_width(s, p.font, px, k));
        let lines: Vec<(String, f32)> = lines
            .into_iter()
            .map(|l| {
                let w = self.line_width(&l, p.font, px, k);
                (l, w)
            })
            .collect();
        let m = self.fonts.line_metrics(p.font, px);
        let line_h = m.line_height / k * p.line_height;
        let width = lines.iter().map(|(_, w)| *w).fold(0.0, f32::max);
        let height = m.line_height / k + line_h * (lines.len().saturating_sub(1)) as f32;
        (lines, Vec2::new(width, height), px, k)
    }

    /// Size of a text block in virtual pixels (same rules as [`Canvas::text`]).
    pub fn measure_text(&mut self, text: &str, p: &TextParams) -> Vec2 {
        self.layout(text, p).1
    }

    pub(crate) fn text_carets(&mut self, text: &str, params: &TextParams) -> Vec<f32> {
        let (px, scale) = self.text_raster(params.size.max(1.0));
        if !text.is_ascii() {
            return self.fonts.shape(text, params.font, px).carets(text).into_iter().map(|x| x / scale).collect();
        }
        let mut stops = vec![0.0];
        let mut width = 0.0;
        let mut previous = None;
        for ch in text.chars() {
            if let Some(previous) = previous {
                width += self.fonts.kern(params.font, previous, ch, px);
            }
            width += self.fonts.glyph(params.font, ch, px).advance;
            stops.push(width / scale);
            previous = Some(ch);
        }
        stops
    }

    /// Draws text and returns the size of the block in virtual pixels.
    pub fn text(&mut self, text: &str, pos: Vec2, p: &TextParams) -> Vec2 {
        self.text_with_shadow(text, pos, p, None)
    }

    /// The shadow is a second glyph pass, not a second label for scenario tests or scene inspection.
    pub fn text_with_shadow(&mut self, text: &str, pos: Vec2, p: &TextParams, shadow: Option<Color>) -> Vec2 {
        self.texts.push(text.to_string());
        if let Some(color) = shadow {
            let offset = Vec2::splat((p.size / 16.0).max(1.0));
            // The shadow of outlined text is the shadow of its outline too.
            let look = TextLook { outline: p.look.outline.map(|(w, _)| (w, color)), glow: None, ..p.look };
            self.paint_text(text, pos + offset, &TextParams { color, look, ..*p }, true);
        }
        self.paint_text(text, pos, p, false)
    }

    fn paint_text(&mut self, text: &str, pos: Vec2, p: &TextParams, shadow: bool) -> Vec2 {
        let (lines, block, px, k) = self.layout(text, p);
        let m = self.fonts.line_metrics(p.font, px);
        let line_h = m.line_height / k * p.line_height;
        let top_left = Self::aligned(pos, block, p.align);
        let field = !p.look.is_plain();
        let mut quads = Vec::new();
        for (i, (line, w)) in lines.iter().enumerate() {
            let mut pen = Vec2::new(top_left.x + (block.x - w) * p.align.x, top_left.y + i as f32 * line_h + m.ascent / k);
            if !line.is_ascii() {
                for shaped in self.fonts.shape(line, p.font, px).glyphs {
                    let glyph = if field { self.fonts.field_shaped(shaped) } else { self.fonts.draw_shaped_glyph(shaped, px) };
                    if glyph.size.x > 0.0 {
                        quads.push((pen + (shaped.origin + glyph.offset) / k, glyph.size / k, glyph.uv_min, glyph.uv_max, glyph.colored));
                    }
                }
                continue;
            }
            let mut prev = None;
            for ch in line.chars() {
                if let Some(pc) = prev {
                    pen.x += self.fonts.kern(p.font, pc, ch, px) / k;
                }
                let g = if field {
                    let (font, index) = self.fonts.find_glyph(p.font, ch);
                    self.fonts.field_glyph(font, index)
                } else {
                    self.fonts.glyph(p.font, ch, px)
                };
                if g.size.x > 0.0 {
                    let tl = pen + g.offset / k;
                    let sz = g.size / k;
                    quads.push((tl, sz, g.uv_min, g.uv_max, g.colored));
                }
                pen.x += g.advance / k;
                prev = Some(ch);
            }
        }
        let mut shapes = vec![0];
        if field {
            let (outline, border) = p.look.outline.map_or((0.0, [0.0; 4]), |(w, c)| (w.max(0.0), c.to_linear()));
            let (glow, extra) = p.look.glow.map_or((0.0, [0.0; 4]), |(w, c)| (w.max(0.0), c.to_linear()));
            // The reach of the field in virtual pixels.
            let plain = ShapeRecord { half: [SPREAD as f32 / k; 2], kind: ShapeKind::Text as u32, ..Default::default() };
            // The outlines of all the letters lie under all the letters: a neighbour never cuts into a glyph.
            shapes = vec![self.add_shape(plain)];
            if outline > 0.0 || glow > 0.0 {
                shapes.insert(0, self.add_shape(ShapeRecord { border, border_width: outline, soft: glow, extra, ..plain }));
            }
        }
        let base = p.color.to_linear();
        let last = shapes.len() - 1;
        for (pass, shape) in shapes.into_iter().enumerate() {
            for &(tl, sz, a, b, colored) in &quads {
                // An emoji keeps its colors and is drawn once: no shadow, no outline.
                let (shape, base) = match colored {
                    true if shadow || pass != last => continue,
                    true => (0, [1.0, 1.0, 1.0, base[3]]),
                    false => (shape, base),
                };
                let br = tl + sz;
                let corners = [tl, Vec2::new(br.x, tl.y), br, Vec2::new(tl.x, br.y)];
                let uv = [a, Vec2::new(b.x, a.y), b, Vec2::new(a.x, b.y)];
                let raw = [0, 1, 2, 0, 2, 3].map(|i| RawVertex2D { shape, ..self.raw_vertex_linear(corners[i], uv[i], base) });
                self.emit(CanvasTexture::Glyphs, false, &raw);
            }
        }
        block
    }
}

fn inside(p: [f32; 2], [l, t, r, b]: [f32; 4]) -> bool {
    p[0] >= l && p[0] <= r && p[1] >= t && p[1] <= b
}

/// Sutherland-Hodgman against the four edges of `clip`, per triangle, keeping the unlit color of every new vertex.
fn clip_raw(verts: &[RawVertex2D], clip: [f32; 4]) -> Vec<RawVertex2D> {
    let mut out = Vec::with_capacity(verts.len());
    for tri in verts.as_chunks::<3>().0 {
        let mut poly = tri.to_vec();
        for (axis, limit, sign) in [(0, clip[0], 1.0), (1, clip[1], 1.0), (0, clip[2], -1.0), (1, clip[3], -1.0)] {
            let depth = |v: &RawVertex2D| (v.pos[axis] - limit) * sign;
            let mut next = Vec::with_capacity(poly.len() + 1);
            for (i, a) in poly.iter().enumerate() {
                let b = &poly[(i + 1) % poly.len()];
                let (da, db) = (depth(a), depth(b));
                if da >= 0.0 {
                    next.push(*a);
                }
                if (da >= 0.0) != (db >= 0.0) {
                    let k = da / (da - db);
                    let mix = |x: f32, y: f32| x + (y - x) * k;
                    next.push(RawVertex2D {
                        pos: a.pos.lerp(b.pos, k),
                        uv: a.uv.lerp(b.uv, k),
                        base: std::array::from_fn(|i| mix(a.base[i], b.base[i])),
                        shape: a.shape,
                    });
                }
            }
            poly = next;
            if poly.len() < 3 {
                break;
            }
        }
        if poly.len() >= 3 {
            for i in 1..poly.len() - 1 {
                out.extend([poly[0], poly[i], poly[i + 1]]);
            }
        }
    }
    out
}

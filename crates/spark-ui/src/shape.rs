//! Boxes the GPU shapes per pixel: rounded corners, borders, gradients, soft shadows and blurred backgrounds, and the
//! outline and glow of text drawn from a distance field.
//!
//! A box is one quad whatever its look. Its numbers travel in a [`ShapeRecord`] that its vertices point to, so boxes
//! of any look share a draw call.

use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use spark_types::Color;

/// Records one frame can hold; a box beyond it is drawn plain.
pub const MAX_SHAPES: usize = 65_536;
/// Strongest background blur, in real pixels.
pub const MAX_BLUR: f32 = 64.0;

/// What a fragment does with its record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ShapeKind {
    /// Plain vertices: the record is not read.
    Plain = 0,
    Box = 1,
    /// A soft shadow around a box, not drawn under the box itself.
    Shadow = 2,
    /// A box that shows the blurred picture behind it.
    Backdrop = 3,
    /// Glyphs from a distance field.
    Text = 4,
}

/// One shape as the shader reads it: seven `vec4`s.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ShapeRecord {
    /// Half the size of the box in its own pixels.
    pub half: [f32; 2],
    /// Width of the soft edge.
    pub soft: f32,
    /// A [`ShapeKind`].
    pub kind: u32,
    /// Corner radii: top left, top right, bottom right, bottom left.
    pub radius: [f32; 4],
    /// The other end of the gradient (linear).
    pub fill2: [f32; 4],
    /// Border or text outline color (linear).
    pub border: [f32; 4],
    /// 0 none, 1 linear, 2 radial.
    pub gradient: f32,
    /// Direction of a linear gradient.
    pub direction: [f32; 2],
    pub border_width: f32,
    /// Box: left, top, width and height of the texture region (0..1). Shadow: offset and half size of its box.
    pub area: [f32; 4],
    /// Corner radii of the box a shadow belongs to; the glow color of text.
    pub extra: [f32; 4],
}

/// The second color of a filled box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gradient {
    pub to: Color,
    /// Direction in radians: 0 = left to right, a quarter turn = top to bottom.
    pub angle: f32,
    /// From the center to the edges instead of along a direction.
    pub radial: bool,
}

/// A soft shadow behind a box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub offset: Vec2,
    /// Width of the soft edge.
    pub blur: f32,
    /// Grows the shadow on every side.
    pub spread: f32,
    pub color: Color,
}

impl Default for Shadow {
    fn default() -> Self {
        Self { offset: Vec2::new(0.0, 4.0), blur: 12.0, spread: 0.0, color: Color::rgba(0.0, 0.0, 0.0, 0.5) }
    }
}

/// How a box is drawn. The default is a plain rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoxLook {
    /// Corner radii: top left, top right, bottom right, bottom left. A radius never exceeds half the shorter side.
    pub radius: [f32; 4],
    pub gradient: Option<Gradient>,
    /// Border width and color, drawn inside the box.
    pub border: Option<(f32, Color)>,
    pub shadow: Option<Shadow>,
    /// Blurs what is already on the screen behind the box (virtual pixels). The fill lies over it.
    pub blur: f32,
}

impl BoxLook {
    pub fn rounded(radius: f32) -> Self {
        Self { radius: [radius; 4], ..Self::default() }
    }

    /// True when four plain corners draw it.
    pub fn is_plain(&self) -> bool {
        self.radius == [0.0; 4] && self.gradient.is_none() && self.border.is_none() && self.shadow.is_none() && self.blur <= 0.0
    }
}

/// Outline and glow of text. Any of them draws the glyphs from a distance field.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextLook {
    /// Outline width (virtual pixels) and color.
    pub outline: Option<(f32, Color)>,
    /// Glow width (virtual pixels) and color.
    pub glow: Option<(f32, Color)>,
    /// Draw from a distance field even without an outline: text that changes its size all the time stays smooth and
    /// does not fill the glyph atlas with one copy per size.
    pub smooth: bool,
}

impl TextLook {
    pub fn is_plain(&self) -> bool {
        self.outline.is_none() && self.glow.is_none() && !self.smooth
    }
}

/// Limits radii to what fits: neighbouring corners never overlap.
pub(crate) fn fit_radius(radius: [f32; 4], half: Vec2) -> [f32; 4] {
    let limit = half.x.min(half.y).max(0.0);
    radius.map(|r| if r.is_finite() { r.clamp(0.0, limit) } else { 0.0 })
}

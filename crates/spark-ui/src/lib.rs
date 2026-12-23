//! 2D canvas, text shaping/atlas, and immediate-mode UI for Spark Engine.
#![forbid(unsafe_code)]

pub mod canvas;
mod distance;
pub mod drag;
mod emoji;
pub mod shape;
pub mod text;
pub mod ui;

pub use canvas::{Align, Batch, Canvas, CanvasTexture, Layer, LayerData, Light2d, NineSlice, SpriteParams, Surface, TextParams, Vertex2D};
pub use shape::{BoxLook, Gradient, Shadow, ShapeRecord, TextLook};
pub use text::{FontId, Fonts};
pub use ui::{Rect, Ui, UiStyle};

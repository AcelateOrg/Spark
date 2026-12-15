//! 2D canvas, text shaping/atlas, and immediate-mode UI for Spark Engine.
#![forbid(unsafe_code)]

pub mod canvas;
pub mod text;
pub mod ui;

pub use canvas::{Align, Batch, Canvas, CanvasTexture, Layer, LayerData, Light2d, SpriteParams, TextParams, Vertex2D};
pub use text::{FontId, Fonts};
pub use ui::{Rect, Ui, UiStyle};

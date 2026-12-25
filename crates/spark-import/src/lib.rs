//! 3D model (glTF/GLB/FBX/Blender) and texture import/caching pipeline for Spark Engine.
#![forbid(unsafe_code)]

pub mod blend;
pub mod clips;
pub mod curves;
pub mod fbx;
pub mod model;
pub mod model_import;
pub mod sink;
pub mod texture_import;

pub use model::{Channel, Clip, Interpolation, ModelData, ModelId, ModelNode, Primitive, Property, Skin, SkinWeights};
pub use sink::{AssetSink, PreparedModel, PreparedModelWithStreams, StagingAssets};
pub use texture_import::TextureMips;

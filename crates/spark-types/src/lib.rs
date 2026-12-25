//! Shared foundational types, handles, geometry, materials, input, and VFS for Spark Engine.
#![forbid(unsafe_code)]

pub mod actions;
pub mod clock;
pub mod color;
mod cube_lut;
pub mod handles;
pub mod ies;
pub mod input;
pub mod material;
pub mod mesh;
pub mod pad_motion;
pub mod panics;
pub mod reflect;
pub mod rumble;
pub mod vfs;
pub mod virtual_mesh;
pub mod web_disk;

pub use glam::{self, EulerRot, Mat3, Mat4, Quat, Vec2, Vec3, Vec4, vec2, vec3, vec4};

pub use color::Color;
pub use handles::{CUBE_FACES, CubemapId, ImageData, MAX_IMAGE_SIDE, MeshId, ModelId, ObjectId, QueryOptions, ShaderId, TextureId};
pub use input::{Gamepad, Input, Key, MouseButton, PadAxis, PadButton};
pub use material::{ALL_LAYERS, BlendMode, MATERIAL_ASSETS, MAX_RENDER_LAYERS, Material};
pub use mesh::{Aabb, MeshData, ShapeHint, SurfaceOpts, Vertex};
pub use reflect::GREATER_THAN_ZERO;

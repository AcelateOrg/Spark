//! Glue for the reflection of engine data (ADR 0004): `ReflectField` for [`Color`] and for the runtime handles
//! ([`MeshId`], [`TextureId`], [`CubemapId`], [`ShaderId`]), and the constants the `#[reflect(range = ...)]`
//! attributes use.

use spark_reflect::{AssetKind, FieldType, ReflectError, ReflectField, Value};

use crate::color::Color;
use crate::handles::ShaderId;
use crate::handles::{CubemapId, MeshId, TextureId};

/// Smallest positive `f32`: an inclusive range bound that means "greater than 0" for `f32` values (radii, masses,
/// the clip planes), which is what the scripting API checks (`positive`). Used as
/// `range = GREATER_THAN_ZERO..=f32::MAX`: `0.0` is rejected, any positive `f32` (denormals too) is accepted.
pub const GREATER_THAN_ZERO: f32 = f32::from_bits(1);

/// Colors are four floats (`r g b a`), reflected as `Value::Color`.
impl ReflectField for Color {
    const FIELD_TYPE: FieldType = FieldType::Color;
    fn to_val(&self) -> Value {
        Value::Color([self.r, self.g, self.b, self.a])
    }
    fn from_val(v: &Value) -> Result<Self, ReflectError> {
        match v {
            Value::Color([r, g, b, a]) | Value::Vec4([r, g, b, a]) => Ok(Color::rgba(*r, *g, *b, *a)),
            other => Err(ReflectError::WrongType { path: String::new(), expected: "color", got: other.type_name() }),
        }
    }
}

macro_rules! impl_handle_field {
    ($t:ty, $kind:ident, $label:literal) => {
        /// A runtime handle. Until assets have a project path (mesh recipes, step C-11) it is shown as
        /// `runtime:<kind>/<index>` and cannot be created from a value, so fields that hold one are
        /// `readonly` and `transient`.
        impl ReflectField for $t {
            const FIELD_TYPE: FieldType = FieldType::Asset(AssetKind::$kind);
            fn to_val(&self) -> Value {
                Value::Asset(format!(concat!("runtime:", $label, "/{}"), self.0))
            }
            fn from_val(v: &Value) -> Result<Self, ReflectError> {
                Err(ReflectError::WrongType {
                    path: String::new(),
                    expected: concat!("a ", $label, " handle (cannot be created from a value yet)"),
                    got: v.type_name(),
                })
            }
        }
    };
}
impl_handle_field!(MeshId, Mesh, "mesh");
impl_handle_field!(TextureId, Texture, "texture");
impl_handle_field!(CubemapId, Cubemap, "cubemap");
impl_handle_field!(ShaderId, Shader, "shader");

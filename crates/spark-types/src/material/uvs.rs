//! Coordinates of the maps of an imported material: which UV set each one reads and how it is transformed.
//!
//! A material is copied for every object and nearly none of them needs this, so it holds a small number and the
//! mappings themselves live once in a table of the process.

use std::sync::RwLock;

use glam::{Mat3, Vec2, Vec3};
use spark_reflect::{FieldType, Reflect, ReflectError, ReflectField, Value};

/// How one map finds its texel: `(dot(u, (x, y, 1)), dot(v, (x, y, 1)))` of the mesh's first or second UV set.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MapUv {
    /// Read the second UV set of the mesh (the first one where the mesh has no second).
    pub second: bool,
    pub u: Vec3,
    pub v: Vec3,
}

impl MapUv {
    pub const IDENTITY: Self = Self { second: false, u: Vec3::X, v: Vec3::Y };

    /// From a matrix that turns `(x, y, 1)` into the coordinates of the texture.
    pub fn new(second: bool, m: Mat3) -> Self {
        let rows = m.transpose();
        Self { second, u: rows.x_axis, v: rows.y_axis }
    }

    pub fn apply(self, uv: Vec2) -> Vec2 {
        Vec2::new(self.u.dot(uv.extend(1.0)), self.v.dot(uv.extend(1.0)))
    }

    /// How much finer the texture repeats than the coordinates themselves, along its U and V.
    pub fn density(self) -> Vec2 {
        Vec2::new(self.u.truncate().length(), self.v.truncate().length())
    }
}

impl Default for MapUv {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// The mappings of all maps but the base texture, whose coordinates are the mesh's own.
#[derive(Clone, Copy, Debug, PartialEq, Reflect, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MapTable {
    pub normal: MapUv,
    /// The green and blue channels of the ORM map.
    pub metallic_roughness: MapUv,
    /// The red channel of the ORM map.
    pub occlusion: MapUv,
    pub emissive: MapUv,
    /// Strength of the normal map (`normalTexture.scale` of glTF).
    pub normal_scale: f32,
}

impl MapTable {
    pub const IDENTITY: Self = Self {
        normal: MapUv::IDENTITY,
        metallic_roughness: MapUv::IDENTITY,
        occlusion: MapUv::IDENTITY,
        emissive: MapUv::IDENTITY,
        normal_scale: 1.0,
    };

    pub fn maps(&self) -> [MapUv; 4] {
        [self.normal, self.metallic_roughness, self.occlusion, self.emissive]
    }

    /// Some map reads the second UV set.
    pub fn uses_second(&self) -> bool {
        self.maps().iter().any(|m| m.second)
    }

    pub fn is_finite(&self) -> bool {
        self.normal_scale.is_finite() && self.maps().iter().all(|m| m.u.is_finite() && m.v.is_finite())
    }

    /// As the surface shader reads it (`SparkUvMaps` in surface.wgsl).
    pub fn rows(&self) -> [[f32; 4]; 9] {
        let mut out = [[0.0; 4]; 9];
        for (i, m) in self.maps().into_iter().enumerate() {
            out[i * 2] = m.u.extend(f32::from(u8::from(m.second))).to_array();
            out[i * 2 + 1] = m.v.extend(0.0).to_array();
        }
        // The two share a texture: it is read a second time only when they differ.
        out[8] = [self.normal_scale, f32::from(u8::from(self.occlusion != self.metallic_roughness)), 0.0, 0.0];
        out
    }
}

impl Default for MapTable {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Every mapping seen so far; entry `i` belongs to number `i + 1`.
static SEEN: RwLock<Vec<MapTable>> = RwLock::new(Vec::new());

/// Number of a [`MapTable`]; 0 = every map uses the mesh's own coordinates.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct MapUvs(u16);

impl MapUvs {
    pub const NONE: Self = Self(0);

    /// Equal tables get equal numbers. A broken table, or one more than fit, reads as [`Self::NONE`].
    pub fn new(table: MapTable) -> Self {
        if table == MapTable::IDENTITY || !table.is_finite() {
            return Self::NONE;
        }
        let mut seen = SEEN.write().unwrap_or_else(|e| e.into_inner());
        let index = seen.iter().position(|t| *t == table).unwrap_or(seen.len());
        let Some(number) = u16::try_from(index + 1).ok() else {
            log::warn!("more than {} different texture mappings: a map falls back to the first UV set", u16::MAX);
            return Self::NONE;
        };
        if index == seen.len() {
            seen.push(table);
        }
        Self(number)
    }

    pub fn table(self) -> MapTable {
        let Some(index) = usize::from(self.0).checked_sub(1) else { return MapTable::IDENTITY };
        SEEN.read().unwrap_or_else(|e| e.into_inner()).get(index).copied().unwrap_or_default()
    }

    pub fn is_none(self) -> bool {
        self.0 == 0
    }

    fn some(self) -> Option<MapTable> {
        (!self.is_none()).then(|| self.table())
    }
}

impl std::fmt::Debug for MapUvs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.some().fmt(f)
    }
}

// Numbers differ from run to run: files hold the mapping itself.
impl serde::Serialize for MapUvs {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.some().serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for MapUvs {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let table = Option::<MapTable>::deserialize(deserializer)?.unwrap_or_default();
        if !table.is_finite() {
            return Err(serde::de::Error::custom("a texture mapping must be finite"));
        }
        Ok(Self::new(table))
    }
}

impl ReflectField for MapUvs {
    const FIELD_TYPE: FieldType = <MapTable as ReflectField>::FIELD_TYPE;
    fn to_val(&self) -> Value {
        self.table().to_val()
    }
    fn from_val(v: &Value) -> Result<Self, ReflectError> {
        MapTable::from_val(v).map(Self::new)
    }
    fn get_path(&self, rest: &str) -> Result<Value, ReflectError> {
        self.table().get_path(rest)
    }
    fn set_path(&mut self, rest: &str, v: Value) -> Result<(), ReflectError> {
        let mut table = self.table();
        table.set_path(rest, v)?;
        *self = Self::new(table);
        Ok(())
    }
}

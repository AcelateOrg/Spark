//! What things are made of: a named surface has a friction, a bounce, a weight and whatever a game wants to know about
//! it (the sound of a step, the sparks of a hit). They are written in `surfaces.toml` or by a script.

use std::collections::BTreeMap;

use spark_reflect::Value;

/// File with the surfaces of a project.
pub const FILE: &str = "surfaces.toml";
const MAX_SURFACES: usize = 1024;

/// One kind of material. What is absent leaves the numbers of the body alone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Surface {
    pub friction: Option<f32>,
    pub bounciness: Option<f32>,
    /// Kilograms per cubic metre, for bodies without a mass.
    pub density: Option<f32>,
    /// Everything else the file or the script says.
    pub data: BTreeMap<String, Value>,
}

/// The surfaces of a world by name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Surfaces {
    list: BTreeMap<String, Surface>,
}

impl Surface {
    /// Sets one of its keys; the known ones must be numbers in range.
    pub fn set(&mut self, key: &str, value: Value) -> Result<(), String> {
        let slot = match key {
            "friction" => &mut self.friction,
            "bounciness" => &mut self.bounciness,
            "density" => &mut self.density,
            _ => {
                self.data.insert(key.into(), value);
                return Ok(());
            }
        };
        let number = match value {
            Value::Float(n) => n as f32,
            Value::Int(n) => n as f32,
            _ => f32::NAN,
        };
        let low = if key == "density" { 1e-3 } else { 0.0 };
        if !number.is_finite() || number < low {
            return Err(format!("{key}: expected a finite number of {low} or more"));
        }
        *slot = Some(number);
        Ok(())
    }
}

impl Surfaces {
    pub fn get(&self, name: &str) -> Option<&Surface> {
        self.list.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.list.keys().map(String::as_str)
    }

    pub fn insert(&mut self, name: &str, surface: Surface) -> Result<(), String> {
        if name.is_empty() || name.len() > 64 {
            return Err("a surface needs a name of at most 64 bytes".into());
        }
        if self.list.len() >= MAX_SURFACES && !self.list.contains_key(name) {
            return Err(format!("more than {MAX_SURFACES} surfaces"));
        }
        self.list.insert(name.into(), surface);
        Ok(())
    }

    /// Adds what a file says: a table for every surface.
    pub fn read(&mut self, text: &str) -> Result<(), String> {
        for (name, entry) in tables(text)? {
            let Value::Map(entry) = entry else { continue };
            let mut surface = Surface::default();
            for (key, value) in entry {
                surface.set(&key, value).map_err(|e| format!("{name}.{e}"))?;
            }
            self.insert(&name, surface)?;
        }
        Ok(())
    }
}

/// The tables of a file by name.
pub(crate) fn tables(text: &str) -> Result<Vec<(String, Value)>, String> {
    let file: toml::Table = text.parse().map_err(|e: toml::de::Error| e.message().to_string())?;
    file.into_iter()
        .map(|(name, entry)| match entry {
            toml::Value::Table(_) => Ok((name, plain(entry))),
            _ => Err(format!("{name}: expected a table: [{name}]")),
        })
        .collect()
}

/// Everything a TOML file says.
pub(crate) fn values(text: &str) -> Result<Vec<(String, Value)>, String> {
    let file: toml::Table = text.parse().map_err(|e: toml::de::Error| at_line(text, &e))?;
    Ok(file.into_iter().map(|(name, value)| (name, plain(value))).collect())
}

fn at_line(text: &str, e: &toml::de::Error) -> String {
    match e.span() {
        Some(span) => format!("line {}: {}", text.get(..span.start).unwrap_or_default().matches('\n').count() + 1, e.message()),
        None => e.message().to_string(),
    }
}

fn plain(v: toml::Value) -> Value {
    match v {
        toml::Value::String(s) => Value::Str(s),
        toml::Value::Integer(i) => Value::Int(i),
        toml::Value::Float(f) => Value::Float(f),
        toml::Value::Boolean(b) => Value::Bool(b),
        toml::Value::Datetime(d) => Value::Str(d.to_string()),
        toml::Value::Array(list) => Value::List(list.into_iter().map(plain).collect()),
        toml::Value::Table(t) => Value::Map(t.into_iter().map(|(k, v)| (k, plain(v))).collect()),
    }
}

/// Reads the surfaces of the project again. No file means none.
pub fn load(world: &mut crate::World) -> Result<(), String> {
    let mut surfaces = Surfaces::default();
    let path = world.assets.root.join(FILE);
    let read = if crate::vfs::is_file(&path) {
        crate::vfs::read_string(&path).map_err(|e| e.to_string()).and_then(|text| surfaces.read(&text))
    } else {
        Ok(())
    };
    let physics = world.physics_mut();
    physics.surfaces = surfaces;
    physics.touch();
    read.map_err(|e| format!("{FILE}: {e}"))
}

/// Name of the surface at a point of an object: what its body says, or the layer painted on the ground there.
pub fn at(world: &crate::World, id: crate::ObjectId, point: crate::Vec3) -> Option<&str> {
    let named = |s: &'_ str| !s.is_empty();
    if let Some(terrain) = world.terrain_for_object(id).and_then(|t| world.terrains.get(t)) {
        let frame = world.scene.world_matrix(terrain.object().unwrap_or(id));
        if frame.determinant() != 0.0 {
            let p = frame.inverse().transform_point3(point);
            let weights = terrain.layer_weights(p.x, p.z);
            let best = (1..4).fold(0, |best, i| if weights[i] > weights[best] { i } else { best });
            if let Some(name) = terrain.layers().get(best).map(|l| l.surface.as_str()).filter(|s| named(s)) {
                return Some(name);
            }
        }
    }
    if let Some(name) = crate::blocks::build::surface_at(world, id, point).filter(|s| named(s)) {
        return Some(name);
    }
    if let Some(name) = crate::solid::surface_at(world, id, point).filter(|s| named(s)) {
        return Some(name);
    }
    world.scene.get(id)?.body.as_ref().map(|b| b.surface.as_str()).filter(|s| named(s))
}

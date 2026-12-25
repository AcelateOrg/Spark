//! Palette files: the pieces a level is built from.
//!
//! ```toml
//! cell = [2, 2, 2]
//!
//! [floor]
//! shape = "box"
//! texture = "textures/stone.png"
//! surface = "stone"
//!
//! [arch]
//! model = "models/castle.glb"
//! part = "Arch_01"
//! collision = "mesh"
//! ```

use crate::clock::SystemTime;
use std::path::Path;
use std::sync::Arc;

use spark_reflect::{Reflect, Value};

use crate::{Color, Vec3};

/// Ending of a palette file.
pub const EXTENSION: &str = "blocks";
const MAX_BYTES: usize = 4 << 20;

/// What a piece without a model looks like. It fills its cell; slopes and stairs rise towards -Z.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, spark_reflect::ReflectEnum)]
pub enum PieceShape {
    /// A model or a prefab instead.
    #[default]
    #[reflect(name = "none")]
    None,
    #[reflect(name = "box")]
    Box,
    /// The lower half of a box.
    #[reflect(name = "slab")]
    Slab,
    /// A thin plate at the bottom.
    #[reflect(name = "floor")]
    Floor,
    /// A thin plate at the -Z side.
    #[reflect(name = "wall")]
    Wall,
    #[reflect(name = "ramp")]
    Ramp,
    /// Where two ramps meet around an outer corner.
    #[reflect(name = "corner")]
    Corner,
    /// Where two ramps meet in an inner corner.
    #[reflect(name = "inner_corner")]
    InnerCorner,
    #[reflect(name = "stairs")]
    Stairs,
    #[reflect(name = "pillar")]
    Pillar,
}

impl PieceShape {
    pub const ALL: [Self; 9] =
        [Self::Box, Self::Slab, Self::Floor, Self::Wall, Self::Ramp, Self::Corner, Self::InnerCorner, Self::Stairs, Self::Pillar];
}

/// How bodies run into a piece.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, spark_reflect::ReflectEnum)]
pub enum Collision {
    /// What suits the shape; the triangles of a model.
    #[default]
    #[reflect(name = "auto")]
    Auto,
    #[reflect(name = "none")]
    None,
    /// The box around the piece.
    #[reflect(name = "box")]
    Box,
    /// The tightest body without dents around the piece.
    #[reflect(name = "hull")]
    Hull,
    /// Every triangle.
    #[reflect(name = "mesh")]
    Mesh,
}

/// Which point of the cell the origin of a model or a prefab stands on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, spark_reflect::ReflectEnum)]
pub enum Origin {
    /// The middle of the floor of the cell.
    #[default]
    #[reflect(name = "bottom")]
    Bottom,
    #[reflect(name = "center")]
    Center,
    /// The corner with the smallest coordinates.
    #[reflect(name = "corner")]
    Corner,
}

/// One piece of a palette.
#[derive(Clone, Debug, PartialEq, spark_reflect::Reflect)]
pub struct Piece {
    /// A model file.
    pub model: String,
    /// The name of one node of the model; empty takes all of it.
    pub part: String,
    /// A prefab, instead of a model. Only what it looks like is used.
    pub prefab: String,
    /// A built-in shape, instead of a model.
    pub shape: PieceShape,
    /// Size of the shape in metres when it is not the cell's; it stands on `origin`.
    #[reflect(unit = "m")]
    pub size: Option<Vec3>,
    /// Scale of the model.
    pub scale: Vec3,
    /// Moves the piece inside its cell.
    #[reflect(unit = "m")]
    pub offset: Vec3,
    /// Turns the piece about the vertical axis, in degrees.
    #[reflect(unit = "deg")]
    pub angle: f32,
    pub origin: Origin,
    /// Color of a shape. A model keeps its own when this is absent.
    pub color: Option<Color>,
    pub texture: String,
    pub normal_map: String,
    #[reflect(range = 0.0..=1.0)]
    pub metallic: Option<f32>,
    #[reflect(range = 0.0..=1.0)]
    pub roughness: Option<f32>,
    /// Light the piece emits.
    pub emissive: Option<Color>,
    pub collision: Collision,
    /// What it is made of: a name from `surfaces.toml`.
    pub surface: String,
    /// Whether agents may walk on it.
    pub nav: bool,
    /// Whether it hides everything behind it, so that covered pieces need not be drawn. Boxes are looked at.
    pub full: Option<bool>,
}

impl Default for Piece {
    fn default() -> Self {
        Self {
            model: String::new(),
            part: String::new(),
            prefab: String::new(),
            shape: PieceShape::None,
            size: None,
            scale: Vec3::ONE,
            offset: Vec3::ZERO,
            angle: 0.0,
            origin: Origin::Bottom,
            color: None,
            texture: String::new(),
            normal_map: String::new(),
            metallic: None,
            roughness: None,
            emissive: None,
            collision: Collision::Auto,
            surface: String::new(),
            nav: true,
            full: None,
        }
    }
}

impl Piece {
    /// The way bodies run into it, with `auto` resolved.
    pub fn collides(&self) -> Collision {
        match (self.collision, self.shape) {
            (Collision::Auto, PieceShape::Box | PieceShape::Slab | PieceShape::Floor | PieceShape::Wall) => Collision::Box,
            (Collision::Auto, PieceShape::Ramp | PieceShape::Corner | PieceShape::Pillar) => Collision::Hull,
            (Collision::Auto, _) => Collision::Mesh,
            (other, _) => other,
        }
    }

    fn check(&self) -> Result<(), String> {
        let given = [!self.model.is_empty(), !self.prefab.is_empty(), self.shape != PieceShape::None].into_iter().filter(|g| *g).count();
        if given != 1 {
            return Err("needs exactly one of model, prefab and shape".into());
        }
        if !self.part.is_empty() && self.model.is_empty() {
            return Err("part: names a node of a model, but there is no model".into());
        }
        if self.scale.abs().min_element() < 1e-4 || self.size.is_some_and(|s| s.min_element() < 1e-4) {
            return Err("scale and size must not be zero".into());
        }
        Ok(())
    }
}

/// The pieces of a file in its order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Palette {
    /// The size of a cell the pieces are made for.
    pub cell: Option<Vec3>,
    pub pieces: Vec<(String, Piece)>,
}

impl Palette {
    pub fn get(&self, name: &str) -> Option<&Piece> {
        self.pieces.iter().find(|(n, _)| n == name).map(|(_, p)| p)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.pieces.iter().map(|(n, _)| n.as_str())
    }

    pub fn read(text: &str) -> Result<Self, String> {
        let mut palette = Self::default();
        for (name, mut value) in crate::surface::values(text)? {
            // One number stands for all three sides.
            let same = |v: &mut Value| {
                if matches!(v, Value::Int(_) | Value::Float(_)) {
                    *v = Value::List(vec![v.clone(); 3]);
                }
            };
            if name == "cell" {
                same(&mut value);
            }
            if let Value::Map(fields) = &mut value {
                fields.iter_mut().filter(|(k, _)| k == "scale" || k == "size").for_each(|(_, v)| same(v));
            }
            match &value {
                Value::Map(_) => {
                    super::grid::check_name(&name)?;
                    let piece = Piece::from_value(&value).map_err(|e| format!("{name}: {e}"))?;
                    piece.check().map_err(|e| format!("{name}: {e}"))?;
                    palette.pieces.push((name, piece));
                }
                Value::List(items) if name == "cell" => {
                    let side = |v: &Value| match v {
                        Value::Int(n) => *n as f32,
                        Value::Float(n) => *n as f32,
                        _ => f32::NAN,
                    };
                    let sides: Vec<f32> = items.iter().map(side).collect();
                    let good = |v: &f32| *v >= super::CELL_SIZES.0 && *v <= super::CELL_SIZES.1;
                    let &[x, y, z] = &sides[..] else { return Err("cell: expected a number or three".into()) };
                    if !sides.iter().all(good) {
                        return Err(format!("cell: every side must be {} to {}", super::CELL_SIZES.0, super::CELL_SIZES.1));
                    }
                    palette.cell = Some(Vec3::new(x, y, z));
                }
                _ => return Err(format!("{name}: expected the table of a piece: [{name}]")),
            }
        }
        if palette.pieces.is_empty() {
            return Err("there are no pieces in it".into());
        }
        if palette.pieces.len() > super::grid::MAX_NAMES {
            return Err(format!("more than {} pieces", super::grid::MAX_NAMES));
        }
        Ok(palette)
    }

    /// Reads a palette file below the folder of the project.
    pub fn load(root: &Path, path: &str) -> Result<Self, String> {
        let file = crate::vfs::jail(root, path)?;
        let text = crate::vfs::read_string(&file).map_err(|e| format!("{path}: {e}"))?;
        if text.len() > MAX_BYTES {
            return Err(format!("{path}: larger than {} MB", MAX_BYTES >> 20));
        }
        Self::read(&text).map_err(|e| format!("{path}: {e}"))
    }
}

/// A palette in use and the state of its file.
#[derive(Clone, Debug)]
pub(crate) struct Loaded {
    pub palette: Result<Arc<Palette>, String>,
    pub modified: Option<SystemTime>,
}

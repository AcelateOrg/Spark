//! Levels built from 3D pieces on a grid: the `blocks` component.
//!
//! A palette file (`.blocks`, see [`palette`]) lists the pieces. The component keeps which piece stands in which cell and
//! how it is turned ([`BlockGrid`]); [`build`] draws the cells as instance sets with one instance cell per chunk and gives
//! every chunk its colliders. Only the chunks that changed are built again.

pub mod build;
pub mod grid;
pub mod palette;
mod shapes;
pub mod turns;

use std::collections::BTreeMap;
use std::sync::Arc;

pub use build::{BlockHit, BlockShape};
pub use grid::{Block, BlockGrid, Cell};
pub use palette::{Collision, Origin, Palette, Piece, PieceShape};

use crate::scene::ObjectId;
use crate::{Vec3, World};

/// Smallest and largest side of a cell in metres.
pub const CELL_SIZES: (f32, f32) = (0.01, 1000.0);

/// A level made of pieces that stand in the cells of a grid.
#[derive(Clone, Debug, PartialEq, spark_reflect::Reflect)]
pub struct Blocks {
    /// The `.blocks` file with the pieces.
    pub palette: String,
    /// Width, height and length of a cell in metres.
    #[reflect(unit = "m", range = 0.01..=1000.0)]
    pub cell: Vec3,
    /// The pieces cast shadows.
    pub shadows: bool,
    /// Pieces farther than this from the camera are not drawn.
    #[reflect(unit = "m", range = 1.0..=100000.0)]
    pub distance: f32,
    /// Collision layer of the pieces; empty is the default one.
    pub layer: String,
    /// Which piece stands where: a line per chunk of 16 x 16 x 16 cells.
    #[reflect(hidden)]
    pub cells: BlockGrid,
}

impl Default for Blocks {
    fn default() -> Self {
        Self { palette: String::new(), cell: Vec3::ONE, shadows: true, distance: 1000.0, layer: String::new(), cells: BlockGrid::default() }
    }
}

impl Blocks {
    /// The size of a cell that calculations may divide by.
    pub fn size(&self) -> Vec3 {
        let side = |v: f32| if v.is_finite() { v.clamp(CELL_SIZES.0, CELL_SIZES.1) } else { 1.0 };
        Vec3::new(side(self.cell.x), side(self.cell.y), side(self.cell.z))
    }

    /// Middle of a cell in the space of the object.
    pub fn center(&self, cell: Cell) -> Vec3 {
        (cell.as_vec3() + 0.5) * self.size()
    }

    /// The cell around a point in the space of the object.
    pub fn cell_at(&self, point: Vec3) -> Cell {
        (point / self.size()).floor().as_ivec3()
    }
}

/// Makes an object of a prefab file. The scene crate above this one knows how.
pub type PrefabLoader = fn(&mut World, &str) -> Result<ObjectId, String>;

/// What the `blocks` components of a world made.
#[derive(Default)]
pub struct BlockWorld {
    pub(crate) built: BTreeMap<ObjectId, build::Built>,
    /// Bodies of chunks: the object with the component and the shape.
    pub(crate) bodies: BTreeMap<ObjectId, (ObjectId, Arc<BlockShape>)>,
    pub(crate) palettes: BTreeMap<String, palette::Loaded>,
    /// Revision of the scene at the last look.
    pub(crate) seen: Option<u64>,
    pub prefabs: Option<PrefabLoader>,
}

impl std::fmt::Debug for BlockWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockWorld").field("levels", &self.built.len()).field("bodies", &self.bodies.len()).finish()
    }
}

impl BlockWorld {
    pub(crate) fn clear(&mut self) {
        *self = Self { prefabs: self.prefabs, ..Self::default() };
    }

    /// The collision shape of a chunk's body and the object of the level it belongs to.
    pub fn body(&self, id: ObjectId) -> Option<(ObjectId, &Arc<BlockShape>)> {
        self.bodies.get(&id).map(|(owner, shape)| (*owner, shape))
    }

    /// Bodies and drawn instance sets a level has, and its chunks.
    pub fn counts(&self, owner: ObjectId) -> Option<(usize, usize, usize)> {
        self.built.get(&owner).map(build::Built::counts)
    }

    /// Why the palette of a level or some of its pieces could not be read.
    pub fn problems(&self, owner: ObjectId) -> &[String] {
        self.built.get(&owner).map_or(&[], |b| &b.problems)
    }
}

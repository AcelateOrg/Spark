//! Streamed worlds: a folder of `cell_X_Z.scene` files around a camera, the `world.toml` manifest that says how big a
//! cell is, and the deterministic split of one big scene into those files (`spark world split`).
//!
//! The runtime half (`world.stream` in `spark-script`) and the command half (`spark world split` in `spark-cli`) use this
//! module, so the file names a stream asks for are exactly the names a split writes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use spark_core::doc::round_degrees;
use spark_core::{EulerRot, FileKind, FileNode, NodeId, Quat, SceneFile, Transform, Vec3};
use spark_reflect::Value;

/// Cell size of a world without a `world.toml`, in meters.
pub const DEFAULT_CELL_SIZE: f32 = 64.0;

/// Name of the manifest in a streamed world folder.
pub const WORLD_MANIFEST_FILE: &str = "world.toml";

/// The scene a streamed world always loads, even with no cell around.
pub const PERSISTENT_SCENE: &str = "persistent.scene";

/// Prefix and suffix of a cell file: `cell_<x>_<z>.scene`.
const CELL_PREFIX: &str = "cell_";
const CELL_SUFFIX: &str = ".scene";

/// A square grid of streamed cells on the XZ plane. A cell covers `[x * size, (x + 1) * size)` on X and the same on Z.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellGrid {
    size: f32,
}

impl CellGrid {
    /// A grid with cells of `size` meters. `size` must be finite and positive.
    pub fn new(size: f32) -> Result<Self, String> {
        if !size.is_finite() || size <= 0.0 {
            return Err(format!("a cell size must be a positive number of meters, got {size}"));
        }
        Ok(Self { size })
    }

    /// Cell size in meters.
    pub fn size(self) -> f32 {
        self.size
    }

    /// The cell a world position belongs to (`floor`, so negative coordinates work).
    pub fn cell_of(self, position: Vec3) -> (i32, i32) {
        // A huge finite coordinate is clamped instead of producing an undefined float -> int cast.
        let at = |v: f32| (v / self.size).floor().clamp(i32::MIN as f32, i32::MAX as f32) as i32;
        (at(position.x), at(position.z))
    }

    /// The corner of a cell (its +X / +Z corner).
    pub fn origin(self, cell: (i32, i32)) -> Vec3 {
        Vec3::new(cell.0 as f32 * self.size, 0.0, cell.1 as f32 * self.size)
    }

    /// `cell_-2_3.scene`: the file name of a cell.
    pub fn file_name(self, cell: (i32, i32)) -> String {
        format!("{CELL_PREFIX}{}_{}{CELL_SUFFIX}", cell.0, cell.1)
    }

    /// The cell a file name names (`cell_-2_3.scene`), or `None` for any other file.
    pub fn parse_file_name(name: &str) -> Option<(i32, i32)> {
        let rest = name.strip_prefix(CELL_PREFIX)?.strip_suffix(CELL_SUFFIX)?;
        let (x, z) = rest.rsplit_once('_')?;
        Some((x.parse().ok()?, z.parse().ok()?))
    }

    /// Chebyshev distance in cells: 0 for the same cell, 1 for a side or diagonal neighbor.
    pub fn distance(a: (i32, i32), b: (i32, i32)) -> u32 {
        a.0.abs_diff(b.0).max(a.1.abs_diff(b.1))
    }

    /// Whether `cell` is at most `radius` cells away from `center` (Chebyshev, so a square).
    pub fn within(self, center: (i32, i32), cell: (i32, i32), radius: i32) -> bool {
        Self::distance(center, cell) <= radius.max(0) as u32
    }
}

/// The `world/world.toml` manifest: how big one streamed cell is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldManifest {
    pub cell_size: f32,
}

impl Default for WorldManifest {
    fn default() -> Self {
        Self { cell_size: DEFAULT_CELL_SIZE }
    }
}

impl WorldManifest {
    /// Reads `folder/world.toml`. A missing file is the default manifest; a file that cannot be read or is malformed is
    /// an error (a stream must not silently use the wrong cell size).
    pub fn load(folder: &Path) -> Result<Self, String> {
        let path = folder.join(WORLD_MANIFEST_FILE);
        if !spark_core::vfs::is_file(&path) {
            return Ok(Self::default());
        }
        let text = spark_core::vfs::read_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Parses the manifest text:
    ///
    /// ```toml
    /// [world]
    /// cell_size = 64
    /// ```
    pub fn parse(text: &str) -> Result<Self, String> {
        let table: toml::Value = toml::from_str(text).map_err(|e| format!("not valid TOML: {e}"))?;
        let world = match table.get("world") {
            Some(toml::Value::Table(t)) => t,
            Some(_) => return Err("[world] must be a table".into()),
            None => return Err("missing [world] table".into()),
        };
        for key in world.keys() {
            if key != "cell_size" {
                return Err(format!("unknown key 'world.{key}' (allowed: cell_size)"));
            }
        }
        let size = match world.get("cell_size") {
            Some(toml::Value::Float(v)) => *v as f32,
            Some(toml::Value::Integer(v)) => *v as f32,
            Some(_) => return Err("world.cell_size must be a number of meters".into()),
            None => DEFAULT_CELL_SIZE,
        };
        CellGrid::new(size).map(|_| Self { cell_size: size })
    }

    /// The canonical manifest text.
    pub fn text(self) -> String {
        format!("[world]\ncell_size = {}\n", self.cell_size)
    }

    /// The grid of this manifest.
    pub fn grid(self) -> CellGrid {
        // The value came from a parsed manifest or the default, which both passed [`CellGrid::new`].
        CellGrid::new(self.cell_size).unwrap_or(CellGrid { size: DEFAULT_CELL_SIZE })
    }
}

/// One scene split into a streamed world.
#[derive(Clone, Debug, PartialEq)]
pub struct SplitWorld {
    /// `persistent.scene`: the environment and the header, no objects.
    pub persistent: SceneFile,
    /// Cell files by cell, in X then Z order (deterministic).
    pub cells: BTreeMap<(i32, i32), SceneFile>,
    pub grid: CellGrid,
}

impl SplitWorld {
    /// The manifest this split was made with.
    pub fn manifest(&self) -> WorldManifest {
        WorldManifest { cell_size: self.grid.size() }
    }
}

/// World pose of one document node, computed from the file's parent links (no `World`, no assets).
fn local_transform(node: &FileNode) -> Transform {
    let Some(v) = node.component("transform") else { return Transform::IDENTITY };
    let vec3 = |field: &str, fallback: Vec3| match v.field(field) {
        Some(Value::Vec3(a)) => Vec3::from_array(*a),
        _ => fallback,
    };
    let position = vec3("position", Vec3::ZERO);
    let scale = vec3("scale", Vec3::ONE);
    let rotation = match v.field("rotation") {
        Some(Value::Vec3(e)) => Quat::from_euler(EulerRot::YXZ, e[1].to_radians(), e[0].to_radians(), e[2].to_radians()),
        _ => Quat::IDENTITY,
    };
    Transform { position, rotation, scale }
}

/// The document form of a transform (the same fields and units as a file).
fn transform_value(t: Transform) -> Value {
    let (yaw, pitch, roll) = t.rotation.normalize().to_euler(EulerRot::YXZ);
    let degree = |r: f32| round_degrees(r.to_degrees());
    Value::Map(vec![
        ("position".into(), Value::Vec3(t.position.to_array())),
        ("rotation".into(), Value::Vec3([degree(pitch), degree(yaw), degree(roll)])),
        ("scale".into(), Value::Vec3(t.scale.to_array())),
    ])
}

/// `parent * local`: where a child sits in the world when its parent has `parent`.
fn compose(parent: Transform, local: Transform) -> Transform {
    Transform {
        position: parent.position + parent.rotation * (parent.scale * local.position),
        rotation: (parent.rotation * local.rotation).normalize(),
        scale: parent.scale * local.scale,
    }
}

/// Splits one scene into a streamed world: every node goes to the cell of its **world** position. A node whose parent
/// lands in another cell becomes a root of its cell file and its world transform is baked into its `transform`
/// component; sibling nodes in the same cell keep their parent.
///
/// The original node ids and names are kept. The environment of the file goes to `persistent.scene`, cell files use the
/// default environment. Output is deterministic: nodes keep file order and cells are ordered by `(x, z)`.
pub fn split_scene(file: &SceneFile, grid: CellGrid) -> Result<SplitWorld, String> {
    if file.kind != FileKind::Scene {
        return Err("only a .scene can be split into a world; a .prefab is not a level".into());
    }
    if let Some(issue) = file.check_structure().into_iter().next() {
        return Err(issue.error.to_string());
    }
    // `file.nodes` is parent-before-child (a document invariant), so one pass has every parent pose.
    let mut world_of: BTreeMap<NodeId, (Transform, (i32, i32))> = BTreeMap::new();
    let mut cell_of_node: BTreeMap<NodeId, (i32, i32)> = BTreeMap::new();
    for node in &file.nodes {
        let local = local_transform(node);
        let pose = match node.parent.as_ref().and_then(|p| world_of.get(p)) {
            Some((parent, _)) => compose(*parent, local),
            None => local,
        };
        let cell = grid.cell_of(pose.position);
        world_of.insert(node.id.clone(), (pose, cell));
        cell_of_node.insert(node.id.clone(), cell);
    }
    let mut cells: BTreeMap<(i32, i32), Vec<FileNode>> = BTreeMap::new();
    for node in &file.nodes {
        let cell = cell_of_node[&node.id];
        let mut out = node.clone();
        // Expanded-prefab bookkeeping is not part of a file and is not needed by a streamed cell.
        out.member = None;
        out.replaced_components.clear();
        let parent_here = node.parent.as_ref().and_then(|p| cell_of_node.get(p)).is_some_and(|pc| *pc == cell);
        if !parent_here {
            out.parent = None;
            out.parent_in = None;
            out.set_component("transform", transform_value(world_of[&node.id].0));
        }
        cells.entry(cell).or_default().push(out);
    }
    let mut persistent = SceneFile::new(FileKind::Scene);
    persistent.name = file.name.clone();
    persistent.comment = file.comment.clone();
    persistent.environment = file.environment;
    persistent.sky_cubemap = file.sky_cubemap.clone();
    let cells = cells
        .into_iter()
        .map(|(cell, nodes)| {
            let mut file = SceneFile::new(FileKind::Scene);
            file.nodes = nodes;
            (cell, file)
        })
        .collect();
    Ok(SplitWorld { persistent, cells, grid })
}

/// Writes a split to `folder`: `world.toml`, `persistent.scene` and one `cell_X_Z.scene` per non-empty cell. Stale
/// `cell_*.scene` files that this split does not produce are removed, so the folder always matches the source scene.
/// Returns the files written, in a stable order.
pub fn write_world(folder: &Path, split: &SplitWorld) -> Result<Vec<PathBuf>, String> {
    use crate::to_string;
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut written = Vec::new();
    let manifest = folder.join(WORLD_MANIFEST_FILE);
    std::fs::write(&manifest, split.manifest().text()).map_err(|e| format!("{}: {e}", manifest.display()))?;
    written.push(manifest);
    let persistent = folder.join(PERSISTENT_SCENE);
    let text = to_string(&split.persistent).map_err(|e| format!("{PERSISTENT_SCENE}: {e}"))?;
    std::fs::write(&persistent, text).map_err(|e| format!("{}: {e}", persistent.display()))?;
    written.push(persistent);
    for (&cell, file) in &split.cells {
        let name = split.grid.file_name(cell);
        let path = folder.join(&name);
        let text = to_string(file).map_err(|e| format!("{name}: {e}"))?;
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        written.push(path);
    }
    // Remove old cells of a previous split: the folder must not hold two versions of the world.
    let Ok(entries) = std::fs::read_dir(folder) else { return Ok(written) };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(cell) = CellGrid::parse_file_name(name) else { continue };
        if split.cells.contains_key(&cell) {
            continue;
        }
        let path = entry.path();
        if let Err(e) = std::fs::remove_file(&path) {
            return Err(format!("{}: {e}", path.display()));
        }
    }
    written.sort();
    Ok(written)
}

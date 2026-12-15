//! Streamed-world statistics. Pure data on [`crate::World`], filled by the script host's `world.stream`; tools read
//! it (`spark report --json`) without knowing about the Lua side.

/// What the streamed world around the camera is doing. All counts describe the last pumped frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamStats {
    /// A stream is configured (`world.stream` has run).
    pub active: bool,
    /// The game folder of the stream (`world` in `world.stream({ folder = "world" })`).
    pub folder: String,
    /// Cell size in meters.
    pub cell_size: f32,
    /// Radius in cells (`radius = 2` loads a 5x5 square).
    pub radius: i32,
    /// Cells instantiated per frame at most.
    pub budget: usize,
    /// Cells whose objects are in the scene.
    pub cells_loaded: usize,
    /// Cells whose files are being read and decoded on the background thread.
    pub cells_loading: usize,
    /// Cells that are needed but not requested yet.
    pub cells_pending: usize,
    /// Cells that finished loading since the stream started.
    pub loads: u64,
    /// Cells unloaded since the stream started.
    pub unloads: u64,
    /// Cell files that could not be read, parsed or instantiated.
    pub errors: u64,
    /// The most cells one frame instantiated (never more than `budget`).
    pub max_cells_per_frame: usize,
}

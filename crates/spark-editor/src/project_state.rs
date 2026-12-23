//! What the editor remembers about one project on this machine: locked nodes, view bookmarks, pinned properties.
//! It lives next to `editor.toml`, never in the game folder: nothing here changes the game or its files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectState {
    /// The folder this file belongs to (for people reading it).
    pub project: String,
    /// Pinned inspector properties in display order: `body.mass`, a whole component `camera`, or a prop of one script
    /// `script:src/player.luau#speed`.
    pub favorites: Vec<String>,
    /// Inspector sections that are folded.
    pub folded: Vec<String>,
    /// Code and asset tabs that "close others" keeps, relative to the project.
    pub pinned_tabs: Vec<String>,
    pub view: ViewState,
    /// Whether the extensions of the project may run here (`None` = not asked yet).
    pub extensions: Option<bool>,
    /// `editor.settings` of every extension as JSON, by its path inside the project.
    pub extension_settings: BTreeMap<String, String>,
    pub debugger: DebuggerState,
    /// By the scene's path inside the project.
    pub scenes: BTreeMap<String, SceneState>,
}

/// The script debugger of a project.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DebuggerState {
    /// `uncaught`, `all`, or empty.
    pub pause_on_error: String,
    pub watches: Vec<String>,
    pub breakpoints: Vec<SavedBreakpoint>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedBreakpoint {
    pub file: String,
    pub line: u32,
    pub enabled: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub condition: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hits: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub log: String,
}

impl Default for SavedBreakpoint {
    fn default() -> Self {
        Self { file: String::new(), line: 1, enabled: true, condition: String::new(), hits: String::new(), log: String::new() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewState {
    /// Move to a bookmark in a short flight instead of a jump.
    pub smooth: bool,
    pub camera_bounds: bool,
    pub camera_preview: bool,
    /// Width of the camera preview in points.
    pub preview_width: f32,
}

impl Default for ViewState {
    fn default() -> Self {
        Self { smooth: true, camera_bounds: true, camera_preview: true, preview_width: 260. }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SceneState {
    pub locked: Vec<String>,
    pub bookmarks: Vec<Bookmark>,
}

/// A saved view of the editor camera.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bookmark {
    pub name: String,
    /// The digit key, if any.
    pub slot: Option<u8>,
    pub position: [f32; 3],
    /// Yaw, pitch and roll in radians.
    pub angles: [f32; 3],
    pub distance: f32,
    /// Height of an orthographic view in meters.
    pub ortho: Option<f32>,
    /// The perspective of the scene's own camera is `None` in both.
    pub perspective: bool,
    pub fov: Option<f32>,
}

impl Default for Bookmark {
    fn default() -> Self {
        Self {
            name: String::new(),
            slot: None,
            position: [0.; 3],
            angles: [0.; 3],
            distance: 10.,
            ortho: None,
            perspective: false,
            fov: None,
        }
    }
}

/// The state and the file it came from.
pub struct Store {
    file: Option<PathBuf>,
    saved: ProjectState,
    pub state: ProjectState,
}

/// A name that stays the same for one folder and differs for two projects called alike.
fn file_name(root: &Path) -> String {
    let full = root.canonicalize().unwrap_or_else(|_| root.to_path_buf()).to_string_lossy().to_lowercase();
    let hash = full.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    let name: String = root
        .file_name()
        .map(|n| n.to_string_lossy().chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).take(40).collect())
        .unwrap_or_default();
    format!("{name}-{hash:016x}.toml")
}

impl Store {
    pub fn load(root: &Path) -> Self {
        // A capture for the docs neither reads nor writes the user's own marks.
        let file = std::env::var_os("SPARK_EDITOR_SCREENSHOT")
            .is_none()
            .then(dirs::config_dir)
            .flatten()
            .map(|dir| dir.join("Spark").join("projects").join(file_name(root)));
        let mut state = ProjectState::default();
        let mut keep = file.clone();
        if let Some(text) = file.as_ref().and_then(|path| std::fs::read_to_string(path).ok()) {
            match toml::from_str(&text) {
                Ok(read) => state = read,
                Err(e) => {
                    // Never overwrite a file this version cannot read.
                    log::warn!("{}: {e}", file.as_deref().unwrap_or(root).display());
                    keep = None;
                }
            }
        }
        state.project = root.display().to_string();
        Self { file: keep, saved: state.clone(), state }
    }

    pub fn scene(&mut self, path: &str) -> &mut SceneState {
        self.state.scenes.entry(path.to_owned()).or_default()
    }

    /// Writes the file when something changed since the last write.
    pub fn save(&mut self) {
        if self.state == self.saved {
            return;
        }
        self.saved = self.state.clone();
        let Some(path) = &self.file else { return };
        let mut state = self.state.clone();
        state.scenes.retain(|_, scene| *scene != SceneState::default());
        let result = toml::to_string_pretty(&state).map_err(|e| e.to_string()).and_then(|text| {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            // A rename replaces the old file in one step.
            let temporary = path.with_extension("tmp");
            std::fs::write(&temporary, text).map_err(|e| e.to_string())?;
            std::fs::rename(&temporary, path).map_err(|e| e.to_string())
        });
        if let Err(e) = result {
            log::warn!("{}: {e}", path.display());
        }
    }
}

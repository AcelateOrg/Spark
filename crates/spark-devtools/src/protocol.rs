//! Message types. Everything is `#[serde(tag = "type")]`: `{"type":"stats","frame":42,...}`.

use serde::{Deserialize, Serialize};

/// Game -> editor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GameMessage {
    /// First message after connecting.
    /// `token` is the value of `SPARK_DEVTOOLS_TOKEN` the editor gave the game (the editor drops connections without the right token, protocol 3+).
    Hello {
        protocol: u32,
        engine: String,
        pid: u32,
        gpu: String,
        #[serde(default)]
        token: String,
    },
    /// Frame numbers, a few times per second.
    Stats(Stats),
    /// The whole scene (see [`SceneSnapshot`]), when the editor subscribed with [`EditorCommand::WatchScene`].
    Scene(SceneSnapshot),
    /// The game logic was paused / resumed (by the editor or the game).
    Paused { paused: bool },
    /// The script host stopped on an error (`None` = the error is gone, e.g. after a hot reload). With a `node_id`
    /// it is not the host: the script of that one object failed (the game keeps running); the editor can mark the
    /// node. Older games never send `node_id`, older editors ignore it (it has a serde default).
    ScriptError {
        message: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node_id: Option<String>,
    },
    /// The answer to [`EditorCommand::Command`] (protocol 4).
    CommandResult(CommandResult),
    /// Which scene files the game has loaded (protocol 5): sent when it changes. `generation` grows with every load and
    /// restart.
    Level { scenes: Vec<String>, generation: u64 },
    /// The answer to [`EditorCommand::Screenshot`] (protocol 5).
    Screenshot {
        request: u64,
        /// The frame that is shown.
        frame: u64,
        width: u32,
        height: u32,
        /// PNG file, base64.
        png: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// From the script debugger (protocol 6).
    Debug {
        #[serde(flatten)]
        message: crate::debug::DebugMessage,
    },
    /// Sent right before the game exits.
    Bye,
}

/// Editor -> game.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EditorCommand {
    /// Stop / continue game logic. Rendering continues, so the window stays alive.
    Pause { paused: bool },
    /// While paused: run exactly `frames` frames of logic.
    Step { frames: u32 },
    /// Restart the game (scene cleared, `start()` runs again), like a hot reload.
    Reload,
    /// Send [`GameMessage::Scene`] every `interval_ms` (`None` = stop).
    WatchScene { interval_ms: Option<u32> },
    /// Turn the in-game F1 debug overlay on / off.
    Overlay { on: bool },
    /// Edit one object of the running scene (id = the id of the scene dump). Only the fields that are Some change;
    /// values must be finite. Reverted by the next Reload like every runtime change.
    SetObject {
        id: u32,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        position: Option<[f32; 3]>,
        #[serde(default)]
        rotation_deg: Option<[f32; 3]>,
        #[serde(default)]
        scale: Option<[f32; 3]>,
        #[serde(default)]
        visible: Option<bool>,
    },
    /// Applies one command (protocol 4; the JSON form is in [`crate::command_json`]) to the running scene through
    /// `World::apply`. The game answers with [`GameMessage::CommandResult`] carrying the same `request`.
    /// Like every runtime change it is reverted by the next Reload.
    Command {
        /// Echoed back in the result, so the editor can match answers to requests.
        #[serde(default)]
        request: u64,
        json: serde_json::Value,
        /// The scene file the node ids belong to (protocol 5). Another level may use the same ids for other objects: a
        /// game that has not loaded this file rejects the command (`other_scene`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scene: Option<String>,
    },
    /// Send the next frame that is drawn (protocol 5). Works while paused.
    Screenshot { request: u64 },
    /// To the script debugger (protocol 6). Commands that ask for something are answered with the same `request`.
    Debug {
        #[serde(default)]
        request: u64,
        #[serde(flatten)]
        command: crate::debug::DebugCommand,
    },
    /// Close the game gracefully.
    Quit,
}

/// The game's answer to one [`EditorCommand::Command`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CommandResult {
    pub request: u64,
    pub ok: bool,
    /// On success: a command that undoes this one (apply it with [`EditorCommand::Command`]). It is plain JSON,
    /// or `{"op":"restore","token":N}` when the exact state is kept in the game (see [`crate::command_json`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inverse: Option<serde_json::Value>,
    /// On success: node ids that were created, changed or deleted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    /// On success, only when the command had implicit parts (generated node ids of a `spawn`): the command with them
    /// filled in. Redo must send this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CommandErrorInfo>,
}

/// Why a command was rejected. Nothing was changed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CommandErrorInfo {
    /// Stable code: `no_such_node`, `unknown_field`, `out_of_range`, `wrong_type`, `bad_command`, ...
    pub code: String,
    pub message: String,
    /// The property path or the place in the command JSON the error is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Did-you-mean names for an unknown field or component.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<String>,
}

impl CommandErrorInfo {
    pub fn from_json_error(e: &crate::command_json::JsonError) -> Self {
        Self { code: e.code.to_string(), message: e.to_string(), path: e.path.clone(), suggestions: Vec::new() }
    }

    pub fn from_command_error(e: &spark_core::CommandError) -> Self {
        use spark_core::CommandError;
        let (path, suggestions) = match e {
            CommandError::Reflect(r) => {
                let s = match r {
                    spark_reflect::ReflectError::UnknownField { suggestions, .. } => suggestions.iter().map(|s| s.to_string()).collect(),
                    _ => Vec::new(),
                };
                (Some(r.path().to_string()), s)
            }
            CommandError::UnknownComponent { name, suggestions } => {
                (Some(name.clone()), suggestions.iter().map(|s| s.to_string()).collect())
            }
            _ => (None, Vec::new()),
        };
        let message = match e {
            CommandError::Reflect(r) => r.to_string(),
            other => other.to_string(),
        };
        Self { code: e.code().to_string(), message, path, suggestions }
    }
}

impl CommandResult {
    pub fn failure(request: u64, error: CommandErrorInfo) -> Self {
        Self { request, ok: false, error: Some(error), ..Self::default() }
    }
}

/// Per-frame numbers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub frame: u64,
    /// Game time in seconds (scaled, stops while paused).
    pub time: f64,
    pub fps: f32,
    pub frame_ms: f32,
    pub min_frame_ms: f32,
    pub max_frame_ms: f32,
    pub objects: usize,
    pub draw_calls: u32,
    pub culled: u32,
    pub triangles: u64,
    pub internal_size: (u32, u32),
    pub paused: bool,
}

/// The scene as the engine dumps it (`Scene::dump_json`). Unknown fields are ignored, so the engine
/// may add more without breaking older editors.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SceneSnapshot {
    #[serde(default)]
    pub frame: u64,
    pub camera: CameraInfo,
    pub objects: Vec<ObjectInfo>,
    /// Objects in the scene when the list was cut short (0 = complete).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub total: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Most objects one snapshot carries: far below [`crate::MAX_LINE`], so a huge scene cannot cut the connection.
pub const MAX_SNAPSHOT_OBJECTS: usize = 20_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CameraInfo {
    pub position: [Option<f32>; 3],
    pub forward: [Option<f32>; 3],
    pub fov: f32,
    pub ortho: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ObjectInfo {
    pub id: u32,
    /// Stable id for commands (protocol 4; `None` from an older game).
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub name: String,
    pub parent: Option<u32>,
    pub mesh: Option<u32>,
    pub position: [Option<f32>; 3],
    pub world_position: [Option<f32>; 3],
    pub rotation_deg: [Option<f32>; 3],
    pub scale: [Option<f32>; 3],
    pub visible: bool,
    pub bounds: Option<[[Option<f32>; 3]; 2]>,
    pub body: Option<BodyInfo>,
    #[serde(default)]
    pub light: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BodyInfo {
    pub kind: String,
    pub velocity: [Option<f32>; 3],
}

impl SceneSnapshot {
    /// Parses the output of `Scene::dump_json`.
    pub fn from_engine_json(frame: u64, json: &str) -> Result<Self, String> {
        let mut s: Self = serde_json::from_str(json).map_err(|e| format!("bad scene json: {e}"))?;
        s.frame = frame;
        if s.objects.len() > MAX_SNAPSHOT_OBJECTS {
            s.total = s.objects.len();
            s.objects.truncate(MAX_SNAPSHOT_OBJECTS);
        }
        Ok(s)
    }
}

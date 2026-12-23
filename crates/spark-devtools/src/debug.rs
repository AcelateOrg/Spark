//! Messages of the script debugger (protocol 6). [`DebugCommand`] goes to the game inside of
//! [`crate::EditorCommand::Debug`], [`DebugMessage`] comes back inside of [`crate::GameMessage::Debug`].
//!
//! The client owns the breakpoints: it always sends the full list, and the game answers with where they landed. Values
//! are lazy: a [`DebugVariable`] with a non-zero `reference` has children to ask for, and references are valid until the
//! game runs on.

use serde::{Deserialize, Serialize};

/// Client -> game.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum DebugCommand {
    /// Starts debugging. A game started with `--debug` waits for this message before it loads its scripts.
    Attach {
        #[serde(default)]
        breakpoints: Vec<Breakpoint>,
        #[serde(default)]
        errors: ErrorPause,
        /// Pause at the first line that runs.
        #[serde(default)]
        stop_on_entry: bool,
    },
    /// Ends debugging: a paused game runs on at full speed.
    Detach,
    /// Replaces all breakpoints. Answered by [`DebugMessage::Breakpoints`].
    SetBreakpoints {
        breakpoints: Vec<Breakpoint>,
    },
    SetErrorPause {
        errors: ErrorPause,
    },
    /// Pause at the next line that runs.
    Pause,
    Continue,
    StepOver,
    StepInto,
    StepOut,
    /// Run on and pause at this line once.
    RunTo {
        file: String,
        line: u32,
    },
    /// Everything that has a call stack: the paused code and the tasks that wait.
    Threads,
    Stack {
        thread: u64,
    },
    Scopes {
        frame: u64,
    },
    Variables {
        reference: u64,
        #[serde(default)]
        start: usize,
        /// 0 = as many as the game likes to send.
        #[serde(default)]
        count: usize,
    },
    /// An expression, or statements, in a frame. `hover`: only what cannot change anything (`self.speed`, `list[2]`).
    Evaluate {
        #[serde(default)]
        frame: Option<u64>,
        text: String,
        #[serde(default)]
        hover: bool,
    },
    /// `value` is an expression, evaluated in the frame the variable belongs to.
    SetVariable {
        reference: u64,
        name: String,
        value: String,
    },
}

/// Which script errors pause the game.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorPause {
    #[default]
    Never,
    /// Errors that no `pcall` of the game handles.
    Uncaught,
    All,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Breakpoint {
    /// Chosen by the client, comes back in the answers.
    pub id: u32,
    /// Relative to the game folder with `/`.
    pub file: String,
    /// From 1.
    pub line: u32,
    /// Pause only when this expression is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// Which hits count: `5` or `== 5` (only the fifth), `>= 5`, `> 5`, `<= 5`, `< 5`, `% 5` (every fifth).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hits: Option<String>,
    /// Do not pause, print this text; `{expression}` is replaced by its value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
}

/// Where a breakpoint is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BreakpointState {
    pub id: u32,
    /// The line with code it was moved to. `None` = it cannot be hit (now).
    pub line: Option<u32>,
    /// Why not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    Breakpoint,
    Step,
    Pause,
    Entry,
    /// [`DebugCommand::RunTo`] got there.
    Goto,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StackFrame {
    /// Number for `Scopes` and `Evaluate`.
    pub id: u64,
    pub name: String,
    pub file: String,
    pub line: u32,
    /// Not empty for the first frame of a coroutine: what it is ("task 3"). The frames below it resumed it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub coroutine: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DebugThread {
    /// [`MAIN_THREAD`] = the paused code.
    pub id: u64,
    pub name: String,
    /// Where it waits, as `file:line`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub place: String,
}

/// [`DebugThread::id`] of the code that is paused, whichever coroutine that is.
pub const MAIN_THREAD: u64 = 1;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DebugScope {
    /// `locals`, `upvalues`, `globals`: stable, for a caption of the client.
    pub kind: String,
    pub reference: u64,
    pub count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DebugVariable {
    pub name: String,
    /// The value as text.
    pub value: String,
    /// `number`, `table`, `Object`, ...
    #[serde(rename = "type")]
    pub kind: String,
    /// Non-zero = it has children.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reference: u64,
    /// How many, when that is known without reading them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
    /// It can be named in `SetVariable`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub writable: bool,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Game -> client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "message", rename_all = "snake_case")]
pub enum DebugMessage {
    /// The script stands still in front of the line of `frames[0]`.
    Stopped {
        reason: StopReason,
        /// The error, or what went wrong with a condition.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// Ids of the breakpoints that were hit.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        breakpoints: Vec<u32>,
        frames: Vec<StackFrame>,
    },
    /// The script runs on; every frame id and reference is void.
    Continued,
    /// Sent when the breakpoints were set, and again when a file with breakpoints was loaded or reloaded.
    Breakpoints { states: Vec<BreakpointState> },
    /// Text of a log point.
    Log { text: String, file: String, line: u32 },
    /// The answer to the command sent with this `request`.
    Reply { request: u64, reply: DebugReply },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum DebugReply {
    Done,
    Error {
        text: String,
    },
    Threads {
        threads: Vec<DebugThread>,
    },
    Stack {
        frames: Vec<StackFrame>,
    },
    Scopes {
        scopes: Vec<DebugScope>,
    },
    /// `total`: how many children there are.
    Variables {
        variables: Vec<DebugVariable>,
        total: usize,
    },
    /// Of `Evaluate` and `SetVariable`; the name is empty.
    Value {
        value: DebugVariable,
    },
}

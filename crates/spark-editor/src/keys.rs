//! The one registry of editor commands and their key bindings.
//!
//! Menus, tooltips, the palette, the settings page and the keyboard all read this table, so a changed binding shows up
//! everywhere. A binding is matched by the letter on the key and, for layouts without Latin letters or with moved
//! punctuation (a Russian `/` is a `.`), by the physical position of the key.

use std::collections::{BTreeMap, HashMap};
use std::sync::RwLock;

use eframe::egui::{self, Event, Key, Modifiers};

use crate::i18n::t;
use crate::settings::PlayKey;

/// Where a command may take its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Any panel. While a text field is edited only combinations and function keys work.
    Global,
    /// The scene document: hierarchy, scene view, previews. Never while text is typed.
    Scene,
    /// The scene view only (plain letters, digits, End).
    View,
    /// The focused code tab.
    Code,
    /// The focused file list of the Project panel.
    Files,
    /// While a script is paused: these keys come before those of every other place.
    Paused,
}

impl Scope {
    /// Two commands can be asked for the same key at the same moment.
    pub fn overlaps(self, other: Scope) -> bool {
        use Scope::{Global, Paused, Scene, View};
        if self == Paused || other == Paused {
            // The keys of a paused script are taken first and only then.
            return self == other;
        }
        self == other || self == Global || other == Global || matches!((self, other), (Scene, View) | (View, Scene))
    }

    pub fn label(self) -> &'static str {
        match self {
            Scope::Global => t("keys.scope_global"),
            Scope::Scene => t("keys.scope_scene"),
            Scope::View => t("keys.scope_view"),
            Scope::Code => t("keys.scope_code"),
            Scope::Files => t("keys.scope_files"),
            Scope::Paused => t("debugger.scope"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    General,
    Edit,
    Scene,
    Camera,
    Visibility,
    Navigation,
    Run,
    Files,
}

impl Category {
    pub const ALL: [Category; 8] = [
        Category::General,
        Category::Edit,
        Category::Scene,
        Category::Camera,
        Category::Visibility,
        Category::Navigation,
        Category::Run,
        Category::Files,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::General => t("keys.cat_general"),
            Category::Edit => t("keys.cat_edit"),
            Category::Scene => t("keys.cat_scene"),
            Category::Camera => t("keys.cat_camera"),
            Category::Visibility => t("keys.cat_visibility"),
            Category::Navigation => t("keys.cat_navigation"),
            Category::Run => t("keys.cat_run"),
            Category::Files => t("keys.cat_files"),
        }
    }
}

macro_rules! commands {
    ($($name:ident, $id:literal, $category:ident, $scope:ident, $keys:literal;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Cmd { $($name,)* }

        /// Every command in menu order.
        pub const COMMANDS: &[Spec] = &[$(Spec {
            cmd: Cmd::$name,
            id: $id,
            label: concat!("cmd.", $id),
            category: Category::$category,
            scope: Scope::$scope,
            defaults: $keys,
        },)*];
    };
}

pub struct Spec {
    pub cmd: Cmd,
    /// Stable name in `editor.toml`.
    pub id: &'static str,
    pub label: &'static str,
    pub category: Category,
    pub scope: Scope,
    /// Bindings separated by spaces.
    defaults: &'static str,
}

commands! {
    NewScene, "new_scene", General, Global, "Ctrl+N";
    Open, "open", General, Global, "Ctrl+O";
    Save, "save", General, Global, "Ctrl+S";
    SaveAs, "save_as", General, Global, "Ctrl+Shift+S";
    SaveAll, "save_all", General, Global, "Ctrl+Alt+S";
    Palette, "palette", General, Global, "Ctrl+Shift+P Ctrl+K";
    Insert, "insert", General, Global, "Ctrl+Shift+A";
    Assistant, "assistant", General, Global, "Ctrl+L";
    Settings, "settings", General, Global, "Ctrl+Comma";
    Keyboard, "keyboard", General, Global, "";

    Undo, "undo", Edit, Scene, "Ctrl+Z";
    Redo, "redo", Edit, Scene, "Ctrl+Y Ctrl+Shift+Z";
    Copy, "copy", Edit, Scene, "Ctrl+C";
    Cut, "cut", Edit, Scene, "Ctrl+X";
    Paste, "paste", Edit, Scene, "Ctrl+V";
    Duplicate, "duplicate", Edit, Scene, "Ctrl+D";
    SelectAll, "select_all", Edit, Scene, "Ctrl+A";
    Rename, "rename", Edit, Scene, "F2";
    Delete, "delete", Edit, Scene, "Delete";
    Group, "group", Edit, Scene, "Ctrl+G";
    Ungroup, "ungroup", Edit, Scene, "Ctrl+Shift+G";

    ToolSelect, "tool_select", Scene, View, "Q";
    ToolMove, "tool_move", Scene, View, "W";
    ToolRotate, "tool_rotate", Scene, View, "E";
    ToolScale, "tool_scale", Scene, View, "R";
    ToolSolids, "tool_solids", Scene, View, "B";
    ToggleAxes, "toggle_axes", Scene, View, "X";
    TogglePivot, "toggle_pivot", Scene, View, "Z";
    ToggleSnap, "toggle_snap", Scene, View, "Shift+G";
    DropFloor, "drop_floor", Scene, View, "End";
    DropSurface, "drop_surface", Scene, View, "Shift+End";
    DropGroup, "drop_group", Scene, View, "Ctrl+End";
    AlignNormal, "align_normal", Scene, View, "Alt+End";

    Frame, "frame", Camera, View, "F";
    Follow, "follow", Camera, View, "Shift+F";
    AlignCamera, "align_camera", Camera, View, "Ctrl+Shift+F";
    AlignView, "align_view", Camera, View, "Ctrl+Alt+F";
    CreateCamera, "create_camera", Camera, View, "";
    ActivateCamera, "activate_camera", Camera, Scene, "";
    LookThrough, "look_through", Camera, View, "C";
    LockCamera, "lock_camera", Camera, View, "Shift+C";
    ExitCamera, "exit_camera", Camera, View, "";
    CameraPreview, "camera_preview", Camera, View, "";
    CameraBounds, "camera_bounds", Camera, View, "";
    Projection, "projection", Camera, View, "O";
    ViewFront, "view_front", Camera, View, "Shift+1";
    ViewSide, "view_side", Camera, View, "Shift+2";
    ViewTop, "view_top", Camera, View, "Shift+3";
    SaveBookmark, "save_bookmark", Camera, View, "";
    Bookmarks, "bookmarks", Camera, View, "Shift+B";

    Isolate, "isolate", Visibility, View, "Slash";
    IsolateAdd, "isolate_add", Visibility, View, "Shift+Slash";
    IsolateRemove, "isolate_remove", Visibility, View, "Alt+Slash";
    HideSelected, "hide_selected", Visibility, View, "H";
    HideOthers, "hide_others", Visibility, View, "Shift+H";
    ShowAll, "show_all", Visibility, View, "Alt+H";
    LockSelected, "lock_selected", Visibility, View, "L";
    LockChildren, "lock_children", Visibility, View, "Shift+L";
    UnlockSelected, "unlock_selected", Visibility, View, "Alt+L";
    UnlockAll, "unlock_all", Visibility, Scene, "";
    ToggleGrid, "toggle_grid", Visibility, View, "G";
    ToggleIcons, "toggle_icons", Visibility, View, "";
    ToggleGizmo, "toggle_gizmo", Visibility, View, "";
    CleanView, "clean_view", Visibility, View, "Shift+V";

    QuickOpen, "quick_open", Navigation, Global, "Ctrl+P";
    ProjectSearch, "project_search", Navigation, Code, "Ctrl+Shift+F";
    NextTab, "next_tab", Navigation, Global, "Ctrl+Tab";
    PreviousTab, "previous_tab", Navigation, Global, "Ctrl+Shift+Tab";
    CloseTab, "close_tab", Navigation, Global, "Ctrl+W";
    ReopenTab, "reopen_tab", Navigation, Global, "Ctrl+Shift+T";
    Back, "back", Navigation, Global, "Alt+ArrowLeft";
    Forward, "forward", Navigation, Global, "Alt+ArrowRight";
    Maximize, "maximize", Navigation, Global, "F11";
    Drawer, "drawer", Navigation, Global, "Ctrl+J";
    Project, "project", Navigation, Global, "Ctrl+Shift+E";
    ShowScene, "show_scene", Navigation, Global, "Alt+1";
    ShowGame, "show_game", Navigation, Global, "Alt+2";
    ShowCode, "show_code", Navigation, Global, "Alt+3";
    History, "history", Navigation, Global, "Ctrl+Shift+H";

    Play, "play", Run, Global, "";
    Stop, "stop", Run, Global, "Shift+F5";
    Restart, "restart", Run, Global, "Ctrl+F5";
    Pause, "pause", Run, Global, "F6";
    Step, "step", Run, Global, "F7";
    FirstFrame, "first_frame", Run, Global, "Ctrl+F7";
    Reload, "reload", Run, Global, "Ctrl+R";
    Check, "check", Run, Global, "F8";

    ToggleBreakpoint, "toggle_breakpoint", Run, Code, "F9";
    Debugger, "debugger", Run, Global, "Ctrl+Shift+D";
    Git, "git", General, Global, "Ctrl+Alt+G";
    Collab, "collab", General, Global, "";
    DebugPause, "debug_pause", Run, Global, "";
    DebugContinue, "debug_continue", Run, Paused, "F5";
    StepOver, "step_over", Run, Paused, "F10";
    StepInto, "step_into", Run, Paused, "F11";
    StepOut, "step_out", Run, Paused, "Shift+F11";
    RunToCursor, "run_to_cursor", Run, Paused, "Ctrl+F10";

    FilesCopy, "files_copy", Files, Files, "Ctrl+C";
    FilesCut, "files_cut", Files, Files, "Ctrl+X";
    FilesPaste, "files_paste", Files, Files, "Ctrl+V";
    FilesDuplicate, "files_duplicate", Files, Files, "Ctrl+D";
    FilesRename, "files_rename", Files, Files, "F2";
    FilesDelete, "files_delete", Files, Files, "Delete";
    FilesFolder, "files_folder", Files, Files, "Ctrl+Shift+N";
    FilesPath, "files_path", Files, Files, "Ctrl+Shift+C";
}

impl Cmd {
    pub fn spec(self) -> &'static Spec {
        // The macro writes the enum and the table from the same list.
        &COMMANDS[self as usize]
    }

    pub fn label(self) -> &'static str {
        t(self.spec().label)
    }

    /// The binding shown in menus and tooltips, empty when the command has none.
    pub fn keys(self) -> String {
        bindings(self).first().map(|b| b.label()).unwrap_or_default()
    }

    /// `Frame selection (F)`.
    pub fn hint(self) -> String {
        with_keys(self.label(), self)
    }
}

/// A caption of its own, with the current keys of the command behind it.
pub fn with_keys(label: &str, cmd: Cmd) -> String {
    let keys = cmd.keys();
    if keys.is_empty() { label.to_owned() } else { format!("{label} ({keys})") }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

impl Binding {
    pub fn new(modifiers: Modifiers, key: Key) -> Self {
        Self { ctrl: modifiers.command, shift: modifiers.shift, alt: modifiers.alt, key }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut out = Self { ctrl: false, shift: false, alt: false, key: Key::Escape };
        let mut found = false;
        for part in text.split('+') {
            match part.trim() {
                "Ctrl" => out.ctrl = true,
                "Shift" => out.shift = true,
                "Alt" => out.alt = true,
                name => {
                    out.key = match name {
                        "ArrowLeft" => Key::ArrowLeft,
                        "ArrowRight" => Key::ArrowRight,
                        "ArrowUp" => Key::ArrowUp,
                        "ArrowDown" => Key::ArrowDown,
                        _ => Key::from_name(name)?,
                    };
                    found = true;
                }
            }
        }
        found.then_some(out)
    }

    /// The form of the settings file.
    pub fn store(self) -> String {
        let key = match self.key {
            Key::ArrowLeft => "ArrowLeft",
            Key::ArrowRight => "ArrowRight",
            Key::ArrowUp => "ArrowUp",
            Key::ArrowDown => "ArrowDown",
            other => other.name(),
        };
        self.text(key)
    }

    pub fn label(self) -> String {
        self.text(match self.key {
            Key::Slash => "/",
            Key::Comma => ",",
            Key::Period => ".",
            Key::Delete => "Del",
            Key::ArrowLeft => "←",
            Key::ArrowRight => "→",
            Key::ArrowUp => "↑",
            Key::ArrowDown => "↓",
            Key::Backtick => "`",
            Key::Minus => "-",
            Key::Equals => "=",
            Key::OpenBracket => "[",
            Key::CloseBracket => "]",
            Key::Semicolon => ";",
            Key::Quote => "'",
            Key::Backslash => "\\",
            other => other.name(),
        })
    }

    fn text(self, key: &str) -> String {
        let mut out = String::new();
        for (on, name) in [(self.ctrl, "Ctrl+"), (self.shift, "Shift+"), (self.alt, "Alt+")] {
            if on {
                out.push_str(name);
            }
        }
        out.push_str(key);
        out
    }

    /// Usable while a text field has the focus: it cannot type a character.
    fn while_typing(self) -> bool {
        self.ctrl || self.alt || function_key(self.key)
    }

    fn matches(self, event: &Event) -> bool {
        let (key, physical, modifiers) = match event {
            Event::Key { key, physical_key, pressed: true, modifiers, .. } => (*key, *physical_key, *modifiers),
            // egui-winit turns the clipboard keys into events of their own.
            Event::Copy => (Key::C, None, Modifiers::COMMAND),
            Event::Cut => (Key::X, None, Modifiers::COMMAND),
            Event::Paste(_) => (Key::V, None, Modifiers::COMMAND),
            _ => return false,
        };
        self.ctrl == modifiers.command
            && self.shift == modifiers.shift
            && self.alt == modifiers.alt
            && (self.key == key || (!latin(key) && physical == Some(self.key)))
    }
}

fn latin(key: Key) -> bool {
    let name = key.name();
    name.len() == 1 && name.as_bytes()[0].is_ascii_alphabetic()
}

fn function_key(key: Key) -> bool {
    key.name().strip_prefix('F').is_some_and(|n| n.parse::<u8>().is_ok())
}

/// `command id -> bindings` of the settings file. An empty list is a command without a key.
pub type Keymap = BTreeMap<String, Vec<String>>;

static ACTIVE: RwLock<Option<HashMap<Cmd, Vec<Binding>>>> = RwLock::new(None);

pub fn defaults(cmd: Cmd, play: PlayKey) -> Vec<Binding> {
    if cmd == Cmd::Play {
        return vec![Binding::new(Modifiers::NONE, play.key())];
    }
    let taken = Binding::new(Modifiers::NONE, play.key());
    let free = |b: &Binding| *b != taken || cmd.spec().scope == Scope::Paused;
    cmd.spec().defaults.split_whitespace().filter_map(Binding::parse).filter(free).collect()
}

/// What `cmd` is bound to under these settings.
pub fn resolve(keymap: &Keymap, cmd: Cmd, play: PlayKey) -> Vec<Binding> {
    match keymap.get(cmd.spec().id) {
        Some(list) => list.iter().filter_map(|text| Binding::parse(text)).collect(),
        None => defaults(cmd, play),
    }
}

pub fn install(keymap: &Keymap, play: PlayKey) {
    let map = COMMANDS.iter().map(|spec| (spec.cmd, resolve(keymap, spec.cmd, play))).collect();
    *ACTIVE.write().unwrap_or_else(|e| e.into_inner()) = Some(map);
}

pub fn bindings(cmd: Cmd) -> Vec<Binding> {
    let active = ACTIVE.read().unwrap_or_else(|e| e.into_inner());
    match &*active {
        Some(map) => map.get(&cmd).cloned().unwrap_or_default(),
        None => defaults(cmd, PlayKey::default()),
    }
}

/// Consumes the key of the first command of `scope` that was pressed and passes `allowed`.
pub fn take(input: &mut egui::InputState, scope: Scope, typing: bool, allowed: impl Fn(Cmd) -> bool) -> Vec<Cmd> {
    let mut out = Vec::new();
    for spec in COMMANDS.iter().filter(|spec| spec.scope == scope) {
        for binding in bindings(spec.cmd) {
            if (!typing || binding.while_typing()) && input.events.iter().any(|e| binding.matches(e)) && allowed(spec.cmd) {
                input.events.retain(|e| !binding.matches(e));
                out.push(spec.cmd);
            }
        }
    }
    out
}

/// One command, for a panel that owns the keyboard itself.
pub fn pressed(input: &mut egui::InputState, cmd: Cmd) -> bool {
    let hit = bindings(cmd).into_iter().find(|b| input.events.iter().any(|e| b.matches(e)));
    if let Some(binding) = hit {
        input.events.retain(|e| !binding.matches(e));
    }
    hit.is_some()
}

/// The digit of `Ctrl+1..9` (`true`) or `1..9` pressed this frame: the slots of the view bookmarks.
pub fn slot(input: &mut egui::InputState) -> Option<(bool, u8)> {
    const DIGITS: [Key; 9] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
    for (n, key) in DIGITS.into_iter().enumerate() {
        for modifiers in [Modifiers::COMMAND, Modifiers::NONE] {
            let binding = Binding::new(modifiers, key);
            if input.events.iter().any(|e| binding.matches(e)) {
                input.events.retain(|e| !binding.matches(e));
                return Some((modifiers.command, n as u8 + 1));
            }
        }
    }
    None
}

/// The first key pressed with its modifiers, for the recorder of the settings page.
pub fn record(input: &mut egui::InputState) -> Option<Binding> {
    let found = input.events.iter().find_map(|e| match e {
        Event::Key { key, physical_key, pressed: true, modifiers, .. } => {
            // Store the Latin name of the key, whatever the layout prints on it.
            let key = if latin(*key) { *key } else { physical_key.unwrap_or(*key) };
            Some(Binding::new(*modifiers, key))
        }
        Event::Copy => Some(Binding::new(Modifiers::COMMAND, Key::C)),
        Event::Cut => Some(Binding::new(Modifiers::COMMAND, Key::X)),
        Event::Paste(_) => Some(Binding::new(Modifiers::COMMAND, Key::V)),
        _ => None,
    });
    if found.is_some() {
        input.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Copy | Event::Cut | Event::Paste(_) | Event::Text(_)));
    }
    found
}

use std::collections::HashSet;

use glam::Vec2;

macro_rules! keys {
    ($($variant:ident => $name:literal),* $(,)?) => {
        /// Keyboard key (physical position, US layout names).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Key { $($variant),* }

        impl Key {
            pub const ALL: &'static [Key] = &[$(Key::$variant),*];

            /// Script name, e.g. `"w"`, `"space"`, `"left"`.
            pub fn name(self) -> &'static str {
                match self { $(Key::$variant => $name),* }
            }

            pub fn from_name(name: &str) -> Option<Key> {
                match name { $($name => Some(Key::$variant),)* _ => None }
            }
        }
    };
}

keys! {
    A => "a", B => "b", C => "c", D => "d", E => "e", F => "f", G => "g", H => "h", I => "i",
    J => "j", K => "k", L => "l", M => "m", N => "n", O => "o", P => "p", Q => "q", R => "r",
    S => "s", T => "t", U => "u", V => "v", W => "w", X => "x", Y => "y", Z => "z",
    Num0 => "0", Num1 => "1", Num2 => "2", Num3 => "3", Num4 => "4",
    Num5 => "5", Num6 => "6", Num7 => "7", Num8 => "8", Num9 => "9",
    Space => "space", Enter => "enter", Escape => "escape", Tab => "tab", Backspace => "backspace",
    Left => "left", Right => "right", Up => "up", Down => "down",
    LShift => "lshift", RShift => "rshift", LCtrl => "lctrl", RCtrl => "rctrl", LAlt => "lalt", RAlt => "ralt",
    F1 => "f1", F2 => "f2", F3 => "f3", F4 => "f4", F5 => "f5", F6 => "f6",
    F7 => "f7", F8 => "f8", F9 => "f9", F10 => "f10", F11 => "f11", F12 => "f12",
    // Punctuation (US layout positions).
    Minus => "minus", Equal => "equal", BracketLeft => "bracketleft", BracketRight => "bracketright",
    Backslash => "backslash", Semicolon => "semicolon", Quote => "quote", Comma => "comma",
    Period => "period", Slash => "slash", Backquote => "backquote",
    // Navigation / editing.
    Insert => "insert", Delete => "delete", Home => "home", End => "end", PageUp => "pageup", PageDown => "pagedown",
    CapsLock => "capslock", NumLock => "numlock", ScrollLock => "scrolllock", PrintScreen => "printscreen",
    Pause => "pause", Menu => "menu", LSuper => "lsuper", RSuper => "rsuper",
    // Numpad (numpad Enter is reported as "enter").
    Numpad0 => "numpad0", Numpad1 => "numpad1", Numpad2 => "numpad2", Numpad3 => "numpad3", Numpad4 => "numpad4",
    Numpad5 => "numpad5", Numpad6 => "numpad6", Numpad7 => "numpad7", Numpad8 => "numpad8", Numpad9 => "numpad9",
    NumpadAdd => "numpad_add", NumpadSubtract => "numpad_subtract", NumpadMultiply => "numpad_multiply",
    NumpadDivide => "numpad_divide", NumpadDecimal => "numpad_decimal",
    F13 => "f13", F14 => "f14", F15 => "f15", F16 => "f16", F17 => "f17", F18 => "f18",
    F19 => "f19", F20 => "f20", F21 => "f21", F22 => "f22", F23 => "f23", F24 => "f24",
}

impl Key {
    /// Keys matched by a script name, including aliases like `"shift"` (either shift key).
    pub fn resolve(name: &str) -> Option<Vec<Key>> {
        let lower = name.trim().to_ascii_lowercase();
        let alias: &[Key] = match lower.as_str() {
            "shift" => &[Key::LShift, Key::RShift],
            "ctrl" | "control" => &[Key::LCtrl, Key::RCtrl],
            "alt" => &[Key::LAlt, Key::RAlt],
            "esc" => &[Key::Escape],
            "return" => &[Key::Enter],
            "super" | "meta" | "cmd" | "command" | "win" | "windows" => &[Key::LSuper, Key::RSuper],
            "lmeta" | "lcmd" | "lwin" => &[Key::LSuper],
            "rmeta" | "rcmd" | "rwin" => &[Key::RSuper],
            "-" => &[Key::Minus],
            "=" | "equals" => &[Key::Equal],
            "[" => &[Key::BracketLeft],
            "]" => &[Key::BracketRight],
            "\\" => &[Key::Backslash],
            ";" => &[Key::Semicolon],
            "'" | "apostrophe" => &[Key::Quote],
            "," => &[Key::Comma],
            "." => &[Key::Period],
            "/" => &[Key::Slash],
            "`" | "grave" | "backtick" | "tilde" => &[Key::Backquote],
            "del" => &[Key::Delete],
            "ins" => &[Key::Insert],
            "pgup" => &[Key::PageUp],
            "pgdn" => &[Key::PageDown],
            "prtsc" | "print" => &[Key::PrintScreen],
            "numpad_plus" => &[Key::NumpadAdd],
            "numpad_minus" => &[Key::NumpadSubtract],
            _ => &[],
        };
        if !alias.is_empty() {
            return Some(alias.to_vec());
        }
        Key::from_name(&lower).map(|k| vec![k])
    }

    /// Every key name and alias, for error messages and docs.
    pub fn names() -> String {
        let mut s: Vec<&str> = Key::ALL.iter().map(|k| k.name()).collect();
        s.extend(["shift", "ctrl", "alt", "super", "esc", "return"]);
        s.join(" ")
    }
}

/// Mouse button. `Back` / `Forward` are the side buttons (4 / 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

const MOUSE_BUTTONS: usize = 5;

impl MouseButton {
    pub const ALL: &'static [MouseButton] =
        &[MouseButton::Left, MouseButton::Right, MouseButton::Middle, MouseButton::Back, MouseButton::Forward];

    /// Script name: `left right middle back forward`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
            Self::Back => "back",
            Self::Forward => "forward",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "middle" => Some(Self::Middle),
            "back" | "x1" | "mouse4" => Some(Self::Back),
            "forward" | "x2" | "mouse5" => Some(Self::Forward),
            _ => None,
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

macro_rules! named {
    ($(#[$m:meta])* $ty:ident { $($variant:ident => $name:literal),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $ty { $($variant),* }

        impl $ty {
            pub const ALL: &'static [$ty] = &[$($ty::$variant),*];
            pub const NAMES: &'static str = concat!($($name, " "),*);

            pub fn name(self) -> &'static str {
                match self { $($ty::$variant => $name),* }
            }

            pub fn from_name(name: &str) -> Option<Self> {
                match name.trim().to_ascii_lowercase().as_str() { $($name => Some($ty::$variant),)* _ => None }
            }

            fn index(self) -> usize {
                self as usize
            }
        }
    };
}

named! {
    /// Gamepad button, Xbox layout names (on PlayStation: a = cross, b = circle, x = square, y = triangle).
    PadButton {
        A => "a", B => "b", X => "x", Y => "y",
        LB => "lb", RB => "rb", LT => "lt", RT => "rt",
        Back => "back", Start => "start", LStick => "lstick", RStick => "rstick",
        Up => "up", Down => "down", Left => "left", Right => "right",
    }
}

named! {
    /// Gamepad axis. Sticks: -1..1, Y up = +1. Triggers: 0..1.
    PadAxis {
        LeftX => "left_x", LeftY => "left_y", RightX => "right_x", RightY => "right_y", LT => "lt", RT => "rt",
    }
}

const PAD_BUTTONS: usize = 16;
const PAD_AXES: usize = 6;
/// Radial dead zone of the sticks when the game does not set one.
pub const DEFAULT_DEAD_ZONE: f32 = 0.15;
/// The largest dead zone a game may set: at 1 the stick would have no travel left.
pub const MAX_DEAD_ZONE: f32 = 0.95;

/// One connected gamepad.
#[derive(Clone, Debug)]
pub struct Gamepad {
    /// Backend id (stable while connected).
    pub id: usize,
    pub name: String,
    /// Radial dead zone of the two sticks (`Input::set_dead_zone`).
    dead_zone: f32,
    down: [bool; PAD_BUTTONS],
    pressed: [bool; PAD_BUTTONS],
    released: [bool; PAD_BUTTONS],
    axes: [f32; PAD_AXES],
    /// `None` without motion sensors, or until [`Input::want_motion`].
    pub motion: Option<crate::pad_motion::Motion>,
}

impl Default for Gamepad {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            dead_zone: DEFAULT_DEAD_ZONE,
            down: [false; PAD_BUTTONS],
            pressed: [false; PAD_BUTTONS],
            released: [false; PAD_BUTTONS],
            axes: [0.0; PAD_AXES],
            motion: None,
        }
    }
}

/// Both axes of the stick that `a` belongs to.
fn stick_pair(a: PadAxis) -> (PadAxis, PadAxis) {
    match a {
        PadAxis::LeftX | PadAxis::LeftY => (PadAxis::LeftX, PadAxis::LeftY),
        _ => (PadAxis::RightX, PadAxis::RightY),
    }
}

/// A stick as one radial value: 0 inside `dead_zone`, the remaining travel rescaled to 0..1 so the output is continuous
/// at the edge, and the length clamped to 1. A diagonal is not faster than a straight push.
fn radial(x: f32, y: f32, dead_zone: f32) -> (f32, f32) {
    let len = x.hypot(y);
    if len <= dead_zone {
        return (0.0, 0.0);
    }
    let scale = ((len - dead_zone) / (1.0 - dead_zone)).min(1.0) / len;
    (x * scale, y * scale)
}

impl Gamepad {
    pub fn down(&self, b: PadButton) -> bool {
        self.down[b.index()]
    }
    pub fn pressed(&self, b: PadButton) -> bool {
        self.pressed[b.index()]
    }
    pub fn released(&self, b: PadButton) -> bool {
        self.released[b.index()]
    }
    /// Axis value with the stick dead zone applied (triggers: 0..1, no dead zone).
    pub fn axis(&self, a: PadAxis) -> f32 {
        match a {
            PadAxis::LT | PadAxis::RT => self.axes[a.index()].clamp(0.0, 1.0),
            _ => {
                let (x, y) = stick_pair(a);
                let (x, y) = radial(self.axes[x.index()], self.axes[y.index()], self.dead_zone);
                if matches!(a, PadAxis::LeftX | PadAxis::RightX) { x } else { y }
            }
        }
    }
    fn button(&mut self, b: PadButton, is_down: bool) {
        let i = b.index();
        if is_down && !self.down[i] {
            self.pressed[i] = true;
        } else if !is_down && self.down[i] {
            self.released[i] = true;
        }
        self.down[i] = is_down;
    }
}

/// [`Input`]'s radial stick dead zone, whose `Default` is [`DEFAULT_DEAD_ZONE`].
#[derive(Clone, Copy, Debug)]
struct DeadZone(f32);

impl Default for DeadZone {
    fn default() -> Self {
        Self(DEFAULT_DEAD_ZONE)
    }
}

/// Keyboard and mouse state for the current frame.
#[derive(Clone, Debug, Default)]
pub struct Input {
    /// Named actions and what they are bound to.
    pub actions: crate::actions::Actions,
    pub(crate) motors: crate::rumble::Motors,
    /// The game reads motion sensors: only then are they turned on.
    motion_wanted: bool,
    /// Window input is muted while the window is inactive or its debugger is paused.
    suspended: bool,
    /// Radial dead zone applied to the sticks before bindings see them.
    dead_zone: DeadZone,
    /// Connected gamepads in connection order (pad 1 = `pads[0]`).
    pub pads: Vec<Gamepad>,
    down: HashSet<Key>,
    pressed: HashSet<Key>,
    released: HashSet<Key>,
    mouse_down: [bool; MOUSE_BUTTONS],
    left_mouse_down: bool,
    touch_pointer: Option<u64>,
    mouse_pressed: [bool; MOUSE_BUTTONS],
    mouse_released: [bool; MOUSE_BUTTONS],
    has_mouse_position: bool,
    /// Cursor position in window pixels (0,0 = top-left).
    pub mouse_position: Vec2,
    /// Cursor movement since the previous frame, in pixels.
    pub mouse_delta: Vec2,
    /// Wheel movement this frame (positive = up).
    pub wheel: f32,
    /// Game wants the cursor hidden and captured (first-person look). `mouse_delta` then comes from raw motion.
    pub lock_mouse: bool,
    /// Edges (pressed / released) not yet seen by any `fixed_update` (frames with 0 fixed steps).
    carry: Edges,
    /// The frame's own edges, parked while `fixed_update` runs with its own view.
    stash: Option<Edges>,
    fixed_seen: bool,
    /// Text typed this frame (layout- and IME-aware, control characters removed). Cleared by `end_frame`.
    pub text: String,
    /// IME composition preview, held until the platform updates, commits or cancels it.
    pub ime_preedit: String,
    /// UTF-8 byte position of the caret in the composition.
    pub ime_cursor: Option<usize>,
    /// A composition was committed this frame. Enter belongs to the IME in this case.
    pub ime_committed: bool,
    /// Keys that went down or auto-repeated (key held) this frame.
    repeated: HashSet<Key>,
    /// What the devices really say while [`Input::hide`] keeps it from the game.
    behind: Option<Box<Input>>,
}

/// Pressed / released state of one frame (or of one fixed step).
#[derive(Clone, Debug, Default)]
struct Edges {
    pressed: HashSet<Key>,
    released: HashSet<Key>,
    mouse_pressed: [bool; MOUSE_BUTTONS],
    mouse_released: [bool; MOUSE_BUTTONS],
    pads: Vec<(usize, [bool; PAD_BUTTONS], [bool; PAD_BUTTONS])>,
}

impl Edges {
    fn cancel_presses(&mut self) {
        self.pressed.clear();
        self.mouse_pressed.fill(false);
        for (_, pressed, _) in &mut self.pads {
            pressed.fill(false);
        }
    }

    fn merge(&mut self, o: &Edges) {
        self.pressed.extend(o.pressed.iter().copied());
        self.released.extend(o.released.iter().copied());
        for i in 0..MOUSE_BUTTONS {
            self.mouse_pressed[i] |= o.mouse_pressed[i];
            self.mouse_released[i] |= o.mouse_released[i];
        }
        for (id, p, r) in &o.pads {
            if let Some(e) = self.pads.iter_mut().find(|e| e.0 == *id) {
                for i in 0..PAD_BUTTONS {
                    e.1[i] |= p[i];
                    e.2[i] |= r[i];
                }
            } else {
                self.pads.push((*id, *p, *r));
            }
        }
    }
}

impl Input {
    /// Whether device input is suspended. This is separate from the simulation time
    /// scale: an in-game pause menu still needs to receive input.
    pub fn suspended(&self) -> bool {
        self.suspended
    }

    /// Release controls on the transition into the background. Backends keep polling
    /// while suspended, so connections stay current but buffered controls cannot replay.
    pub fn set_suspended(&mut self, suspended: bool) {
        if suspended && !self.suspended {
            self.release_all();
        }
        self.suspended = suspended;
    }

    /// From here on nothing is pressed, typed or moved, until [`Input::show`]: something over the game listens instead.
    pub fn hide(&mut self) {
        if self.behind.is_some() {
            return;
        }
        let mut blank = Self {
            suspended: self.suspended,
            dead_zone: self.dead_zone,
            has_mouse_position: self.has_mouse_position,
            mouse_position: self.mouse_position,
            pads: self.pads.iter().map(|p| Gamepad { id: p.id, name: p.name.clone(), ..Default::default() }).collect(),
            ..Default::default()
        };
        blank.trade(self);
        blank.behind = Some(Box::new(std::mem::take(self)));
        *self = blank;
    }

    /// The devices are back, and what the game set meanwhile stays.
    pub fn show(&mut self) {
        if let Some(mut real) = self.behind.take() {
            real.trade(self);
            *self = *real;
        }
    }

    /// What the devices say, hidden or not.
    pub fn devices(&self) -> &Self {
        self.behind.as_deref().unwrap_or(self)
    }

    /// Swaps what belongs to the game and not to the devices.
    fn trade(&mut self, other: &mut Self) {
        std::mem::swap(&mut self.actions, &mut other.actions);
        std::mem::swap(&mut self.motors, &mut other.motors);
        std::mem::swap(&mut self.lock_mouse, &mut other.lock_mouse);
        std::mem::swap(&mut self.dead_zone, &mut other.dead_zone);
    }

    /// Held down right now.
    pub fn down(&self, key: Key) -> bool {
        self.down.contains(&key)
    }

    /// Went down this frame.
    pub fn pressed(&self, key: Key) -> bool {
        self.pressed.contains(&key)
    }

    /// Went up this frame.
    pub fn released(&self, key: Key) -> bool {
        self.released.contains(&key)
    }

    /// Went down or auto-repeated this frame (held keys repeat at the OS rate): menus, text fields.
    pub fn repeated(&self, key: Key) -> bool {
        self.repeated.contains(&key)
    }

    /// Text typed this frame.
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn mouse_down(&self, button: MouseButton) -> bool {
        self.mouse_down[button.index()]
    }

    pub fn mouse_pressed(&self, button: MouseButton) -> bool {
        self.mouse_pressed[button.index()]
    }

    pub fn mouse_released(&self, button: MouseButton) -> bool {
        self.mouse_released[button.index()]
    }

    /// Any key, mouse button or gamepad button went down this frame.
    pub fn any_pressed(&self) -> bool {
        !self.pressed.is_empty() || self.mouse_pressed.iter().any(|b| *b) || self.pads.iter().any(|p| p.pressed.iter().any(|b| *b))
    }

    /// Gamepad by 1-based number; `None` = not connected.
    pub fn pad(&self, n: usize) -> Option<&Gamepad> {
        n.checked_sub(1).and_then(|i| self.pads.get(i))
    }

    // ---- Gamepads (fed by the window backend) ----

    pub fn pad_connected(&mut self, id: usize, name: impl Into<String>) {
        if !self.pads.iter().any(|p| p.id == id) {
            self.pads.push(Gamepad { id, name: name.into(), dead_zone: self.dead_zone.0, ..Default::default() });
        }
    }

    pub fn pad_disconnected(&mut self, id: usize) {
        self.pads.retain(|p| p.id != id);
        // A backend may reuse the same slot on the next connection. The old
        // device's carried/stashed edges must never reach its replacement.
        self.carry.pads.retain(|entry| entry.0 != id);
        if let Some(frame) = &mut self.stash {
            frame.pads.retain(|entry| entry.0 != id);
        }
    }

    /// Sets the radial dead zone of the sticks, 0..[`MAX_DEAD_ZONE`], for this and every later pad. Inside the zone an
    /// axis reports 0; the remaining travel is rescaled to 0..1, so there is no jump at the edge.
    pub fn set_dead_zone(&mut self, value: f32) {
        let value = value.clamp(0.0, MAX_DEAD_ZONE);
        self.dead_zone = DeadZone(value);
        for p in &mut self.pads {
            p.dead_zone = value;
        }
    }

    /// Current radial stick dead zone (default [`DEFAULT_DEAD_ZONE`]).
    pub fn dead_zone(&self) -> f32 {
        self.dead_zone.0
    }

    pub fn pad_button_event(&mut self, id: usize, button: PadButton, is_down: bool) {
        if !self.suspended
            && let Some(p) = self.pads.iter_mut().find(|p| p.id == id)
        {
            p.button(button, is_down);
        }
    }

    /// Raw axis value: sticks -1..1 (Y up = +1), triggers 0..1. Triggers also act as `lt` / `rt` buttons.
    /// Asks the window backend for the motion sensors.
    pub fn want_motion(&mut self) {
        self.motion_wanted = true;
    }

    pub fn motion_wanted(&self) -> bool {
        self.motion_wanted
    }

    pub fn pad_motion_event(&mut self, id: usize, motion: crate::pad_motion::Motion) {
        if !self.suspended
            && let Some(p) = self.pads.iter_mut().find(|p| p.id == id)
        {
            p.motion = Some(motion);
        }
    }

    pub fn pad_axis_event(&mut self, id: usize, axis: PadAxis, value: f32) {
        if !self.suspended
            && let Some(p) = self.pads.iter_mut().find(|p| p.id == id)
        {
            p.axes[axis.index()] = value;
            match axis {
                PadAxis::LT => p.button(PadButton::LT, value > 0.5),
                PadAxis::RT => p.button(PadButton::RT, value > 0.5),
                _ => {}
            }
        }
    }

    // ---- Feeding events (window backend / tests) ----

    pub fn key_event(&mut self, key: Key, is_down: bool) {
        if self.suspended {
            return;
        }
        if is_down {
            if self.down.insert(key) {
                self.pressed.insert(key);
            }
            // A press while already down is an OS auto-repeat.
            self.repeated.insert(key);
        } else if self.down.remove(&key) {
            self.released.insert(key);
        }
    }

    /// Typed text (winit `KeyboardInput.text`, IME commit). Control characters (Enter, Backspace, ...) are dropped.
    pub fn text_event(&mut self, text: &str) {
        if !self.suspended {
            self.text.extend(text.chars().filter(|c| !c.is_control()));
        }
    }

    pub fn mouse_button_event(&mut self, button: MouseButton, is_down: bool) {
        if self.suspended {
            return;
        }
        let is_down = if button == MouseButton::Left {
            self.left_mouse_down = is_down;
            is_down || self.touch_pointer.is_some()
        } else {
            is_down
        };
        self.set_mouse_button(button, is_down);
    }

    fn set_mouse_button(&mut self, button: MouseButton, is_down: bool) {
        let i = button.index();
        if is_down && !self.mouse_down[i] {
            self.mouse_pressed[i] = true;
        } else if !is_down && self.mouse_down[i] {
            self.mouse_released[i] = true;
        }
        self.mouse_down[i] = is_down;
    }

    /// The first active touch controls the UI pointer. Other fingers leave it alone.
    pub fn touch_start(&mut self, id: u64, position: Vec2) {
        if !self.suspended && self.touch_pointer.is_none() && !self.left_mouse_down && !self.lock_mouse {
            self.touch_pointer = Some(id);
            self.mouse_moved(position);
            self.set_mouse_button(MouseButton::Left, true);
        }
    }

    pub fn touch_move(&mut self, id: u64, position: Vec2) {
        if self.touch_pointer == Some(id) {
            self.mouse_moved(position);
        }
    }

    pub fn touch_end(&mut self, id: u64, position: Option<Vec2>) {
        if self.touch_pointer == Some(id) {
            self.touch_pointer = None;
            self.mouse_moved(position.unwrap_or(Vec2::splat(-1.0)));
            self.set_mouse_button(MouseButton::Left, self.left_mouse_down);
        }
    }

    /// Raw mouse movement (not limited by the window edge). Used while `lock_mouse` is on.
    pub fn mouse_motion(&mut self, delta: Vec2) {
        if self.lock_mouse && !self.suspended {
            self.mouse_delta += delta;
        }
    }

    pub fn mouse_moved(&mut self, position: Vec2) {
        if self.suspended {
            return;
        }
        if self.has_mouse_position && !self.lock_mouse {
            self.mouse_delta += position - self.mouse_position;
        }
        self.mouse_position = position;
        self.has_mouse_position = true;
    }

    pub fn wheel_event(&mut self, amount: f32) {
        if !self.suspended {
            self.wheel += amount;
        }
    }

    fn take_edges(&mut self) -> Edges {
        let pads = self.pads.iter_mut().map(|p| (p.id, std::mem::take(&mut p.pressed), std::mem::take(&mut p.released))).collect();
        Edges {
            pressed: std::mem::take(&mut self.pressed),
            released: std::mem::take(&mut self.released),
            mouse_pressed: std::mem::take(&mut self.mouse_pressed),
            mouse_released: std::mem::take(&mut self.mouse_released),
            pads,
        }
    }

    fn put_edges(&mut self, e: Edges) {
        self.pressed = e.pressed;
        self.released = e.released;
        self.mouse_pressed = e.mouse_pressed;
        self.mouse_released = e.mouse_released;
        for p in &mut self.pads {
            let (pr, re) = e.pads.iter().find(|x| x.0 == p.id).map(|x| (x.1, x.2)).unwrap_or_default();
            p.pressed = pr;
            p.released = re;
        }
    }

    /// Switches `pressed` / `released` to the view of a fixed step. The first fixed step of a
    /// frame sees every edge that happened since the previous fixed step (including frames that
    /// ran no fixed step at all, e.g. at 144 Hz), later steps of the same frame see none — so a
    /// key press is reported to `fixed_update` exactly once and never lost.
    pub fn begin_fixed_step(&mut self, first: bool) {
        if !first {
            self.note_action_axes(true);
        }
        self.actions.fixed = true;
        if first {
            let frame = self.take_edges();
            let mut view = std::mem::take(&mut self.carry);
            view.merge(&frame);
            self.stash = Some(frame);
            self.put_edges(view);
            self.fixed_seen = true;
        } else {
            self.take_edges();
        }
    }

    /// `pressed` of the frame itself, even while a fixed step has its own view (frame events).
    pub fn frame_pressed(&self, key: Key) -> bool {
        self.stash.as_ref().map_or_else(|| self.pressed(key), |e| e.pressed.contains(&key))
    }

    pub fn frame_released(&self, key: Key) -> bool {
        self.stash.as_ref().map_or_else(|| self.released(key), |e| e.released.contains(&key))
    }

    pub fn frame_mouse_pressed(&self, b: MouseButton) -> bool {
        self.stash.as_ref().map_or_else(|| self.mouse_pressed(b), |e| e.mouse_pressed[b.index()])
    }

    pub fn frame_mouse_released(&self, b: MouseButton) -> bool {
        self.stash.as_ref().map_or_else(|| self.mouse_released(b), |e| e.mouse_released[b.index()])
    }

    /// Restores the frame's own `pressed` / `released` for `update` (after the fixed steps).
    pub fn end_fixed_steps(&mut self) {
        if let Some(frame) = self.stash.take() {
            self.put_edges(frame);
            self.note_action_axes(true);
        }
        self.actions.fixed = false;
    }

    /// Forgets edges no fixed step has seen (a paused game: presses in a pause menu are not for `fixed_update`).
    pub fn drop_carried(&mut self) {
        self.carry = Edges::default();
        self.note_action_axes(true);
    }

    /// Call after each update: clears per-frame state.
    pub fn end_frame(&mut self) {
        self.note_action_axes(false);
        if !self.fixed_seen {
            let e = self.take_edges();
            self.carry.merge(&e);
        }
        self.fixed_seen = false;
        self.pressed.clear();
        self.released.clear();
        self.repeated.clear();
        self.text.clear();
        self.ime_committed = false;
        self.mouse_pressed = [false; MOUSE_BUTTONS];
        self.mouse_released = [false; MOUSE_BUTTONS];
        for p in &mut self.pads {
            p.pressed = [false; PAD_BUTTONS];
            p.released = [false; PAD_BUTTONS];
        }
        self.mouse_delta = Vec2::ZERO;
        self.wheel = 0.0;
    }

    /// Releases everything (e.g. window lost focus).
    pub fn release_all(&mut self) {
        // A press that has not reached a fixed step yet must not activate a control
        // on returning to the game. Keep releases for consumers that track held keys.
        self.carry.cancel_presses();
        if let Some(frame) = &mut self.stash {
            frame.cancel_presses();
        }
        self.pressed.clear();
        self.repeated.clear();
        self.text.clear();
        self.wheel = 0.0;
        self.mouse_pressed.fill(false);
        self.mouse_delta = Vec2::ZERO;
        // A cancelled drag is not a click, and the next cursor position is a new origin.
        self.mouse_position = Vec2::splat(-1.0);
        self.has_mouse_position = false;
        self.touch_pointer = None;
        self.ime_preedit.clear();
        self.ime_cursor = None;
        self.ime_committed = false;
        let keys: Vec<Key> = self.down.iter().copied().collect();
        for k in keys {
            self.key_event(k, false);
        }
        for &b in MouseButton::ALL {
            self.mouse_button_event(b, false);
        }
        // Gamepads too: a held stick or button would keep the player running while the window has no focus.
        for p in &mut self.pads {
            p.pressed.fill(false);
            for &b in PadButton::ALL {
                p.button(b, false);
            }
            p.axes = [0.0; PAD_AXES];
            if let Some(m) = &mut p.motion {
                m.gyro = glam::Vec3::ZERO;
            }
        }
    }
}

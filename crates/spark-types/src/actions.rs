//! Input actions: names (`"jump"`) bound to keys, mouse buttons and gamepads, so a game can be rebound.

use std::collections::BTreeMap;

use glam::Vec2;

use crate::input::{Input, Key, MouseButton, PadAxis, PadButton};

/// One thing an action is bound to. Text form: `"space"`, `"mouse:left"`, `"pad:a"`, `"pad:left_x+"`.
#[derive(Clone, Debug, PartialEq)]
pub enum Binding {
    /// Any of these keys (`"shift"` is two).
    Keys(Vec<Key>, String),
    Mouse(MouseButton),
    Pad(PadButton),
    /// Half of an axis: above / below zero.
    PadAxis(PadAxis, f32),
    /// All of them together: `"ctrl+s"`, `"pad:lb+pad:a"`.
    Chord(Vec<Binding>),
}

/// An axis counts as "down" from here on.
const AXIS_DOWN: f32 = 0.5;

impl Binding {
    pub fn parse(text: &str) -> Result<Self, String> {
        let t = text.trim().to_ascii_lowercase();
        let parts = chord_parts(&t);
        if parts.len() > 1 {
            return parts.into_iter().map(Self::parse).collect::<Result<_, _>>().map(Self::Chord);
        }
        if let Some(m) = t.strip_prefix("mouse:") {
            return MouseButton::from_name(m)
                .map(Self::Mouse)
                .ok_or_else(|| format!("unknown mouse button '{m}' (left, right, middle, back, forward)"));
        }
        if let Some(p) = t.strip_prefix("pad:") {
            for (end, sign) in [('+', 1.0), ('-', -1.0)] {
                if let Some(a) = p.strip_suffix(end) {
                    let axis = PadAxis::from_name(a);
                    return axis
                        .map(|a| Self::PadAxis(a, sign))
                        .ok_or_else(|| format!("unknown gamepad axis '{a}' ({})", PadAxis::NAMES.trim_end()));
                }
            }
            return PadButton::from_name(p).map(Self::Pad).ok_or_else(|| {
                format!("unknown gamepad button '{p}' ({}; an axis needs its direction: \"pad:left_x+\")", PadButton::NAMES.trim_end())
            });
        }
        Key::resolve(&t)
            .map(|k| Self::Keys(k, t))
            .ok_or_else(|| format!("unknown key '{text}' (or use \"mouse:left\", \"pad:a\", \"pad:left_x+\")"))
    }

    pub fn name(&self) -> String {
        match self {
            Self::Keys(_, name) => name.clone(),
            Self::Mouse(b) => format!("mouse:{}", b.name()),
            Self::Pad(b) => format!("pad:{}", b.name()),
            Self::PadAxis(a, sign) => format!("pad:{}{}", a.name(), if *sign > 0.0 { '+' } else { '-' }),
            Self::Chord(parts) => parts.iter().map(Self::name).collect::<Vec<_>>().join("+"),
        }
    }

    /// 0..1.
    fn strength(&self, input: &Input) -> f32 {
        let on = |b: bool| if b { 1.0 } else { 0.0 };
        match self {
            Self::Keys(k, _) => on(k.iter().any(|k| input.down(*k))),
            Self::Mouse(b) => on(input.mouse_down(*b)),
            Self::Pad(b) => on(input.pads.iter().any(|p| p.down(*b))),
            Self::PadAxis(a, sign) => input.pads.iter().map(|p| (p.axis(*a) * sign).clamp(0.0, 1.0)).fold(0.0, f32::max),
            Self::Chord(parts) => parts.iter().map(|b| b.strength(input)).fold(1.0, f32::min),
        }
    }

    fn edges(&self, input: &Input) -> (bool, bool) {
        match self {
            Self::Keys(k, _) => (k.iter().any(|k| input.pressed(*k)), k.iter().any(|k| input.released(*k))),
            Self::Mouse(b) => (input.mouse_pressed(*b), input.mouse_released(*b)),
            Self::Pad(b) => (input.pads.iter().any(|p| p.pressed(*b)), input.pads.iter().any(|p| p.released(*b))),
            // Their edges come from how they were at the end of the last frame.
            Self::PadAxis(..) | Self::Chord(..) => (false, false),
        }
    }
}

/// The keys and buttons of `ctrl+s`. The plus of an axis (`pad:left_x+`) belongs to its name.
fn chord_parts(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('+') {
        let axis = rest[..at].strip_prefix("pad:").is_some_and(|a| PadAxis::from_name(a).is_some());
        let end = at + usize::from(axis);
        let next = if axis { rest.get(end..).and_then(|r| r.strip_prefix('+')) } else { rest.get(at + 1..) };
        let Some(next) = next.filter(|n| !n.is_empty() && at > 0) else { break };
        out.push(&rest[..end]);
        rest = next;
    }
    out.push(rest);
    out
}

#[derive(Clone, Debug, Default)]
struct Action {
    bindings: Vec<Binding>,
    /// A bound axis was over the limit at the end of the last frame / of the last fixed step.
    axis_frame: bool,
    axis_fixed: bool,
    /// The set it belongs to; `None` = always on.
    set: Option<String>,
    /// Its set is on, and its keys were let go since: the press that opened a menu does nothing in it.
    armed: bool,
    /// Seconds it has been down, and how long the press lasted that ended this frame.
    held: f32,
    last_held: f32,
}

/// Actions to press one after another.
#[derive(Clone, Debug, Default)]
struct Combo {
    steps: Vec<String>,
    /// Longest pause between two steps, seconds.
    window: f32,
    at: usize,
    since: f32,
    fired: bool,
}

impl Action {
    fn axis_down(&self, input: &Input) -> bool {
        self.bindings.iter().any(|b| matches!(b, Binding::PadAxis(..) | Binding::Chord(..)) && b.strength(input) >= AXIS_DOWN)
    }
}

/// The actions of a game. Part of [`Input`].
#[derive(Clone, Debug, Default)]
pub struct Actions {
    map: BTreeMap<String, Action>,
    /// Sets that are on.
    sets: std::collections::BTreeSet<String>,
    combos: BTreeMap<String, Combo>,
    /// Real seconds of this frame.
    dt: f32,
    /// Inside a fixed step: axis edges compare with the previous fixed step.
    pub(crate) fixed: bool,
}

impl Actions {
    /// Replaces the bindings of an action (an empty list: the action exists and is never down).
    pub fn bind(&mut self, action: &str, bindings: Vec<Binding>) {
        // Rebinding does not move an action out of its set.
        let set = self.map.get(action).and_then(|a| a.set.clone());
        self.map.insert(action.to_string(), Action { bindings, set, ..Default::default() });
    }

    /// Puts an action in a set: it works only while the set is on.
    pub fn put_in_set(&mut self, action: &str, set: &str) {
        if let Some(a) = self.map.get_mut(action) {
            a.set = Some(set.to_string());
            a.armed = false;
        }
    }

    pub fn set_of(&self, action: &str) -> Option<&str> {
        self.map.get(action)?.set.as_deref()
    }

    /// Every set some action is in.
    pub fn all_sets(&self) -> std::collections::BTreeSet<&str> {
        self.map.values().filter_map(|a| a.set.as_deref()).collect()
    }

    /// Turns these sets on and every other one off.
    pub fn use_sets(&mut self, sets: impl IntoIterator<Item = String>) {
        self.sets = sets.into_iter().collect();
        for a in self.map.values_mut() {
            if a.set.as_ref().is_some_and(|s| !self.sets.contains(s)) {
                a.armed = false;
            }
        }
    }

    pub fn active_sets(&self) -> impl Iterator<Item = &str> {
        self.sets.iter().map(String::as_str)
    }

    /// Names a sequence of actions; pressed one after another with at most `window` seconds between two of them, they
    /// fire the combo.
    pub fn define_combo(&mut self, name: &str, steps: Vec<String>, window: f32) {
        self.combos.insert(name.to_string(), Combo { steps, window, ..Default::default() });
    }

    pub fn combo_names(&self) -> impl Iterator<Item = &str> {
        self.combos.keys().map(String::as_str)
    }

    fn on(&self, a: &Action) -> bool {
        a.set.as_ref().is_none_or(|s| a.armed && self.sets.contains(s))
    }

    pub fn bindings(&self, action: &str) -> Option<&[Binding]> {
        self.map.get(action).map(|a| a.bindings.as_slice())
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.map.keys().map(String::as_str)
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    /// Forgets every action that is not in the list.
    pub fn keep(&mut self, names: &[&str]) {
        self.map.retain(|name, _| names.contains(&name.as_str()));
    }
}

impl Input {
    /// How far an action is pressed, 0..1. `None`: no such action.
    pub fn action_strength(&self, action: &str) -> Option<f32> {
        let a = self.actions.map.get(action)?;
        Some(if self.actions.on(a) { self.strength_of(a) } else { 0.0 })
    }

    fn strength_of(&self, a: &Action) -> f32 {
        a.bindings.iter().map(|b| b.strength(self)).fold(0.0, f32::max)
    }

    /// Seconds an action has been held; 0 while it is up.
    pub fn action_held(&self, action: &str) -> Option<f32> {
        self.actions.map.get(action).map(|a| if self.actions.on(a) { a.held } else { 0.0 })
    }

    /// True in the one frame in which a held action reaches `seconds`.
    pub fn action_held_for(&self, action: &str, seconds: f32) -> Option<bool> {
        let held = self.action_held(action)?;
        Some(held > 0.0 && held >= seconds && held - self.actions.dt < seconds)
    }

    /// Let go this frame after a press of at most `seconds`.
    pub fn action_tapped(&self, action: &str, seconds: f32) -> Option<bool> {
        let short = self.actions.map.get(action)?.last_held <= seconds;
        Some(self.action_released(action)? && short)
    }

    /// The last step of a combo was made this frame.
    pub fn combo_fired(&self, combo: &str) -> Option<bool> {
        self.actions.combos.get(combo).map(|c| c.fired)
    }

    /// Moves what counts time on by one frame: held actions, combos, vibration. Call at the start of a frame, after its
    /// events arrived. `dt` is real time.
    pub fn advance(&mut self, dt: f32) {
        self.advance_motors(dt);
        self.actions.dt = dt;
        let mut map = std::mem::take(&mut self.actions.map);
        let mut pressed = Vec::new();
        for (name, a) in &mut map {
            let down = self.strength_of(a) >= AXIS_DOWN;
            let edge = a.bindings.iter().any(|b| b.edges(self).0) || (a.axis_down(self) && !a.axis_frame);
            if a.set.as_ref().is_some_and(|s| self.actions.sets.contains(s)) {
                a.armed |= !down || edge;
            }
            if !self.actions.on(a) {
                (a.held, a.last_held) = (0.0, 0.0);
                continue;
            }
            if down {
                a.held = if edge && a.held == 0.0 { f32::MIN_POSITIVE } else { a.held + dt };
            } else {
                a.last_held = std::mem::take(&mut a.held);
            }
            if edge {
                pressed.push(name.clone());
            }
        }
        self.actions.map = map;
        for c in self.actions.combos.values_mut() {
            c.fired = false;
            c.since += dt;
            if c.since > c.window {
                c.at = 0;
            }
            for name in &pressed {
                if c.steps.get(c.at) == Some(name) {
                    c.at += 1;
                    c.since = 0.0;
                } else if c.steps.contains(name) {
                    // A wrong step; it may be the first one of a new try.
                    c.at = usize::from(c.steps.first() == Some(name));
                    c.since = 0.0;
                }
            }
            if !c.steps.is_empty() && c.at >= c.steps.len() {
                c.at = 0;
                c.fired = true;
            }
        }
    }

    pub fn action_down(&self, action: &str) -> Option<bool> {
        self.action_strength(action).map(|s| s >= AXIS_DOWN)
    }

    /// `plus` minus `minus`, -1..1: a key counts 1, a stick its analog strength. `None`: an action is unknown.
    pub fn action_axis(&self, minus: &str, plus: &str) -> Option<f32> {
        Some(self.action_strength(plus)? - self.action_strength(minus)?)
    }

    /// `(x, y)` from four actions: x = [`Self::action_axis`]`(left, right)`, y = `(down, up)`. The length is clamped
    /// to 1, so a diagonal does not move faster than a single direction.
    pub fn action_vector(&self, left: &str, right: &str, down: &str, up: &str) -> Option<Vec2> {
        let v = Vec2::new(self.action_axis(left, right)?, self.action_axis(down, up)?);
        let len = v.length();
        Some(if len > 1.0 { v / len } else { v })
    }

    /// Went down this frame (in `fixed_update`: since the last fixed step).
    pub fn action_pressed(&self, action: &str) -> Option<bool> {
        let a = self.actions.map.get(action)?;
        if !self.actions.on(a) {
            return Some(false);
        }
        Some(a.bindings.iter().any(|b| b.edges(self).0) || (a.axis_down(self) && !self.axis_was(a)))
    }

    pub fn action_released(&self, action: &str) -> Option<bool> {
        let a = self.actions.map.get(action)?;
        if !self.actions.on(a) {
            return Some(false);
        }
        Some(a.bindings.iter().any(|b| b.edges(self).1) || (!a.axis_down(self) && self.axis_was(a)))
    }

    fn axis_was(&self, a: &Action) -> bool {
        if self.actions.fixed { a.axis_fixed } else { a.axis_frame }
    }

    /// Remembers which bound axes are over the limit: after a frame (`fixed` = false) or a fixed step.
    pub(crate) fn note_action_axes(&mut self, fixed: bool) {
        let mut map = std::mem::take(&mut self.actions.map);
        for a in map.values_mut() {
            let down = a.axis_down(self);
            if fixed {
                a.axis_fixed = down;
            } else {
                a.axis_frame = down;
            }
        }
        self.actions.map = map;
    }

    /// The first thing that was pressed this frame, as a binding: "press a key" of a controls menu.
    pub fn captured(&self) -> Option<Binding> {
        if let Some(k) = Key::ALL.iter().find(|k| self.pressed(**k)) {
            return Some(Binding::Keys(vec![*k], k.name().to_string()));
        }
        if let Some(b) = MouseButton::ALL.iter().find(|b| self.mouse_pressed(**b)) {
            return Some(Binding::Mouse(*b));
        }
        for p in &self.pads {
            if let Some(b) = PadButton::ALL.iter().find(|b| p.pressed(**b)) {
                return Some(Binding::Pad(*b));
            }
            // Triggers are buttons already.
            for a in [PadAxis::LeftX, PadAxis::LeftY, PadAxis::RightX, PadAxis::RightY] {
                if p.axis(a).abs() >= AXIS_DOWN {
                    return Some(Binding::PadAxis(a, p.axis(a).signum()));
                }
            }
        }
        None
    }
}

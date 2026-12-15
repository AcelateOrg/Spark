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
}

/// An axis counts as "down" from here on.
const AXIS_DOWN: f32 = 0.5;

impl Binding {
    pub fn parse(text: &str) -> Result<Self, String> {
        let t = text.trim().to_ascii_lowercase();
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
        }
    }

    fn edges(&self, input: &Input) -> (bool, bool) {
        match self {
            Self::Keys(k, _) => (k.iter().any(|k| input.pressed(*k)), k.iter().any(|k| input.released(*k))),
            Self::Mouse(b) => (input.mouse_pressed(*b), input.mouse_released(*b)),
            Self::Pad(b) => (input.pads.iter().any(|p| p.pressed(*b)), input.pads.iter().any(|p| p.released(*b))),
            Self::PadAxis(..) => (false, false),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Action {
    bindings: Vec<Binding>,
    /// A bound axis was over the limit at the end of the last frame / of the last fixed step.
    axis_frame: bool,
    axis_fixed: bool,
}

impl Action {
    fn axis_down(&self, input: &Input) -> bool {
        self.bindings.iter().any(|b| matches!(b, Binding::PadAxis(..)) && b.strength(input) >= AXIS_DOWN)
    }
}

/// The actions of a game. Part of [`Input`].
#[derive(Clone, Debug, Default)]
pub struct Actions {
    map: BTreeMap<String, Action>,
    /// Inside a fixed step: axis edges compare with the previous fixed step.
    pub(crate) fixed: bool,
}

impl Actions {
    /// Replaces the bindings of an action (an empty list: the action exists and is never down).
    pub fn bind(&mut self, action: &str, bindings: Vec<Binding>) {
        self.map.insert(action.to_string(), Action { bindings, ..Default::default() });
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
}

impl Input {
    /// How far an action is pressed, 0..1. `None`: no such action.
    pub fn action_strength(&self, action: &str) -> Option<f32> {
        let a = self.actions.map.get(action)?;
        Some(a.bindings.iter().map(|b| b.strength(self)).fold(0.0, f32::max))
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
        Some(a.bindings.iter().any(|b| b.edges(self).0) || (a.axis_down(self) && !self.axis_was(a)))
    }

    pub fn action_released(&self, action: &str) -> Option<bool> {
        let a = self.actions.map.get(action)?;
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

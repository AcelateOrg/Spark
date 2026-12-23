//! Animation on top of clips: a state machine with parameters and blends, root motion and inverse kinematics.
//!
//! The parts here are plain data; [`crate::animation`] runs them for a model instance.

use std::collections::BTreeMap;

use glam::{Quat, Vec3};

/// How a condition compares a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compare {
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
}

/// `"speed > 0.1"`, `"grounded"` (not zero), `"!grounded"` (zero).
#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    pub param: String,
    pub compare: Compare,
    pub value: f32,
}

impl Condition {
    pub fn parse(text: &str) -> Result<Self, String> {
        let t = text.trim();
        // Two-character operators first.
        const OPS: [(&str, Compare); 6] = [
            ("<=", Compare::LessEqual),
            (">=", Compare::GreaterEqual),
            ("==", Compare::Equal),
            ("~=", Compare::NotEqual),
            ("<", Compare::Less),
            (">", Compare::Greater),
        ];
        let name = |s: &str| {
            let s = s.trim();
            let ok = !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
            if ok { Ok(s.to_string()) } else { Err(format!("condition '{text}': '{s}' is not a parameter name")) }
        };
        for (op, compare) in OPS {
            if let Some((l, r)) = t.split_once(op) {
                let value = match r.trim() {
                    "true" => 1.0,
                    "false" => 0.0,
                    r => r
                        .parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .ok_or_else(|| format!("condition '{text}': '{r}' is not a number"))?,
                };
                return Ok(Self { param: name(l)?, compare, value });
            }
        }
        match t.strip_prefix('!') {
            Some(p) => Ok(Self { param: name(p)?, compare: Compare::Equal, value: 0.0 }),
            None => Ok(Self { param: name(t)?, compare: Compare::NotEqual, value: 0.0 }),
        }
    }

    fn holds(&self, v: f32) -> bool {
        match self.compare {
            Compare::Less => v < self.value,
            Compare::LessEqual => v <= self.value,
            Compare::Greater => v > self.value,
            Compare::GreaterEqual => v >= self.value,
            Compare::Equal => v == self.value,
            Compare::NotEqual => v != self.value,
        }
    }
}

/// What a state plays.
#[derive(Clone, Debug, PartialEq)]
pub enum Motion {
    Clip(usize),
    /// Clips along one parameter, sorted by value: between two of them both play, in step with each other.
    Blend {
        param: String,
        points: Vec<(f32, usize)>,
    },
    /// Two-dimensional blend space. Samples are (x, y, clip).
    Blend2D {
        x: String,
        y: String,
        points: Vec<(f32, f32, usize)>,
    },
    /// A blend of blends, across one parameter (sorted by x) or two.
    Tree {
        x: String,
        y: Option<String>,
        points: Vec<(f32, f32, Motion)>,
    },
    /// The state is a group: entering it enters one of its states.
    Group {
        start: usize,
        /// Goes back to the state it was left in.
        remember: bool,
    },
}

impl Motion {
    fn params(&self, out: &mut BTreeMap<String, f32>) {
        let (x, y) = match self {
            Motion::Blend { param, .. } => (param, None),
            Motion::Blend2D { x, y, .. } => (x, Some(y)),
            Motion::Tree { x, y, points } => {
                points.iter().for_each(|p| p.2.params(out));
                (x, y.as_ref())
            }
            Motion::Clip(_) | Motion::Group { .. } => return,
        };
        for name in std::iter::once(x).chain(y) {
            out.insert(name.clone(), 0.0);
        }
    }

    /// Adds the clips with their share of `share`.
    fn weigh(&self, params: &BTreeMap<String, f32>, share: f32, out: &mut Vec<(usize, f32)>) {
        let value = |name: &String| params.get(name).copied().unwrap_or(0.0);
        let mut add = |clip: usize, weight: f32| match out.iter_mut().find(|w| w.0 == clip) {
            Some(w) => w.1 += weight * share,
            None => out.push((clip, weight * share)),
        };
        match self {
            Motion::Clip(c) => add(*c, 1.0),
            Motion::Blend { param, points } => {
                along_line(value(param), points.iter().map(|p| p.0)).for_each(|(i, w)| add(points[i].1, w));
            }
            Motion::Blend2D { x, y, points } => {
                on_plane((value(x), value(y)), points.iter().map(|p| (p.0, p.1))).into_iter().for_each(|(i, w)| add(points[i].2, w));
            }
            Motion::Tree { x, y, points } => {
                let shares: Vec<(usize, f32)> = match y {
                    None => along_line(value(x), points.iter().map(|p| p.0)).collect(),
                    Some(y) => on_plane((value(x), value(y)), points.iter().map(|p| (p.0, p.1))),
                };
                for (i, w) in shares {
                    points[i].2.weigh(params, share * w, out);
                }
            }
            Motion::Group { .. } => {}
        }
    }
}

/// The two neighbours of `v` on a sorted axis, with their weights.
fn along_line(v: f32, points: impl ExactSizeIterator<Item = f32> + Clone) -> impl Iterator<Item = (usize, f32)> {
    let last = points.len().saturating_sub(1);
    let (a, b) = match points.clone().position(|p| p >= v) {
        None => ((last, 1.0), None),
        Some(next) => {
            let mut near = points.skip(next.saturating_sub(1));
            let (before, at) = (near.next().unwrap_or(v), near.next().unwrap_or(v));
            if next == 0 || at == v {
                ((next, 1.0), None)
            } else {
                let k = (v - before) / (at - before);
                ((next - 1, 1.0 - k), Some((next, k)))
            }
        }
    };
    std::iter::once(a).chain(b)
}

/// Samples of a plane weighted by the inverse square of their distance (sum 1).
fn on_plane((x, y): (f32, f32), points: impl Iterator<Item = (f32, f32)>) -> Vec<(usize, f32)> {
    let mut weights = Vec::new();
    for (i, (px, py)) in points.enumerate() {
        let distance = (f64::from(x) - f64::from(px)).powi(2) + (f64::from(y) - f64::from(py)).powi(2);
        if distance < 1e-12 {
            return vec![(i, 1.0)];
        }
        weights.push((i, 1.0 / distance));
    }
    let total: f64 = weights.iter().map(|w| w.1).sum();
    weights.into_iter().map(|(i, w)| (i, (w / total) as f32)).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub name: String,
    pub motion: Motion,
    pub speed: f32,
    pub looping: bool,
    /// The group it is in.
    pub parent: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transition {
    /// `None` = from any state.
    pub from: Option<usize>,
    pub to: usize,
    pub when: Vec<Condition>,
    /// Waits until this share of the clip has played (1 = its end).
    pub after: Option<f32>,
    /// Cross-fade (seconds).
    pub fade: f32,
    /// Keeps the speed of the body instead of playing both clips during the fade.
    pub inertial: bool,
}

/// A transition a machine took.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub to: usize,
    pub fade: f32,
    pub inertial: bool,
}

/// A state machine of one model instance.
#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    pub states: Vec<State>,
    pub transitions: Vec<Transition>,
    pub params: BTreeMap<String, f32>,
    /// Parameters that fall back to 0 when a transition uses them.
    pub triggers: Vec<String>,
    /// Never a group.
    pub current: usize,
    /// State each group was in last.
    pub last: BTreeMap<usize, usize>,
}

impl Machine {
    /// Every parameter named by a blend or a condition exists (0 at first).
    pub fn new(states: Vec<State>, transitions: Vec<Transition>, triggers: Vec<String>, initial: usize) -> Self {
        let mut params: BTreeMap<String, f32> = triggers.iter().map(|t| (t.clone(), 0.0)).collect();
        states.iter().for_each(|s| s.motion.params(&mut params));
        for c in transitions.iter().flat_map(|t| &t.when) {
            params.insert(c.param.clone(), 0.0);
        }
        let mut machine = Self { states, transitions, params, triggers, current: initial, last: BTreeMap::new() };
        machine.current = machine.inside(initial);
        machine
    }

    /// The state that entering `state` ends in: itself, or one inside a group.
    fn inside(&self, mut state: usize) -> usize {
        for _ in 0..=self.states.len() {
            let Motion::Group { start, remember } = self.states[state].motion else { break };
            state = self.last.get(&state).copied().filter(|_| remember).unwrap_or(start);
        }
        state
    }

    /// The state and the groups it is in, inside out.
    pub fn around(&self, state: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(state), |&s| self.states[s].parent).take(self.states.len())
    }

    /// The machine is in the state or in the group of that name.
    pub fn is_in(&self, name: &str) -> bool {
        self.around(self.current).any(|s| self.states[s].name == name)
    }

    /// The transition to take now; `progress` is how much of the current state has played (0..1, 1 = done once).
    pub fn step(&mut self, progress: f32) -> Option<Step> {
        let within = |state: usize| self.around(self.current).any(|s| s == state);
        let t = self.transitions.iter().find(|t| {
            t.from.is_none_or(within)
                && (t.from.is_some() || !within(t.to))
                && t.after.is_none_or(|a| progress >= a)
                && t.when.iter().all(|c| c.holds(self.params.get(&c.param).copied().unwrap_or(0.0)))
        })?;
        let (to, fade, inertial) = (t.to, t.fade, t.inertial);
        for c in &t.when {
            if self.triggers.contains(&c.param) {
                self.params.insert(c.param.clone(), 0.0);
            }
        }
        let left: Vec<usize> = self.around(self.current).collect();
        self.last.extend(left.windows(2).map(|w| (w[1], w[0])));
        self.current = self.inside(to);
        Some(Step { to: self.current, fade, inertial })
    }

    /// The clips of a state with their weights (sum 1).
    pub fn weights(&self, state: usize) -> Vec<(usize, f32)> {
        let mut out = Vec::new();
        self.states[state].motion.weigh(&self.params, 1.0, &mut out);
        out
    }
}

// ---------------------------------------------------------------------------------------------------------
// The authored form: a state machine, blend spaces and event markers as data of an object

use crate::bones::{BoneConstraint, SpringBones};
use spark_reflect::Reflect;

/// Most states of one machine.
pub const MAX_STATES: usize = 256;
/// Most transitions of one machine.
pub const MAX_TRANSITIONS: usize = 1024;
/// Most samples of one blend space.
pub const MAX_SAMPLES: usize = 256;
/// Most event markers of one machine.
pub const MAX_MARKERS: usize = 4096;
/// Most values one marker carries.
pub const MAX_PAYLOAD: usize = 32;

/// One sample of a blend space: a place on the axes and the clip played there.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct BlendSample {
    /// Value of the first axis.
    pub x: f32,
    /// Value of the second axis (ignored by a one-dimensional space).
    pub y: f32,
    /// Clip played here, by the animation's name.
    pub clip: String,
    /// A state whose clip or blend plays here instead: a blend inside a blend.
    pub state: Option<String>,
}

impl Default for BlendSample {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0, clip: String::new(), state: None }
    }
}

/// Where a state's clips blend: across one parameter (`x`) or two (`x` and `y`). Clips closer to the current parameter
/// values play louder; the weights sum to one.
#[derive(Clone, Debug, PartialEq, Reflect, Default)]
pub struct BlendSpace {
    /// Parameter of the first axis.
    pub x: String,
    /// Parameter of the second axis; absent = a one-dimensional blend (obj:animate's `blend`).
    pub y: Option<String>,
    /// The clips and where they play.
    pub samples: Vec<BlendSample>,
}

/// One named overlay active for the lifetime of a state. Missing masks affect the whole rig.
#[derive(Clone, Debug, PartialEq, Reflect, serde::Serialize, serde::Deserialize)]
pub struct StateLayer {
    pub name: String,
    pub clip: String,
    pub mask: Vec<String>,
    pub additive: bool,
    pub looping: bool,
    #[reflect(range = 0.0..=1.0, step = 0.05)]
    pub weight: f32,
    pub speed: f32,
    #[reflect(range = 0.0..=f64::MAX, step = 0.05, unit = "s")]
    pub fade: f32,
    pub order: i32,
}

impl Default for StateLayer {
    fn default() -> Self {
        Self {
            name: String::new(),
            clip: String::new(),
            mask: Vec::new(),
            additive: false,
            looping: true,
            weight: 1.0,
            speed: 1.0,
            fade: 0.0,
            order: 0,
        }
    }
}

/// One state of the machine: a clip, a blend space, or a group of other states (the ones that name it as `parent`).
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct MachineState {
    /// Name the transitions and `initial` use.
    pub name: String,
    /// Clip the state plays, by the animation's name (absent = it plays `blend_space`).
    pub clip: Option<String>,
    /// Blend space the state plays instead of a single clip.
    pub blend_space: Option<BlendSpace>,
    /// Playback speed multiplier (negative plays backwards).
    #[reflect(range = -100.0..=100.0, clamp, step = 0.05)]
    pub speed: f32,
    /// Repeats; a one-shot state ends and holds its last frame.
    pub looping: bool,
    /// Overlays started on entering this state and removed on exit.
    pub layers: Vec<StateLayer>,
    /// The group it is in: a state that plays nothing itself. Transitions from a group leave from all its states.
    pub parent: Option<String>,
    /// Of a group: the state it starts in (absent = its first one).
    pub start: Option<String>,
    /// Of a group: entering it again goes on in the state it was left in.
    pub remember: bool,
    /// Where the editor draws it.
    pub place: Option<glam::Vec2>,
}

impl Default for MachineState {
    fn default() -> Self {
        Self {
            name: String::new(),
            clip: None,
            blend_space: None,
            speed: 1.0,
            looping: true,
            layers: Vec::new(),
            parent: None,
            start: None,
            remember: false,
            place: None,
        }
    }
}

/// One transition of the machine: an edge taken when its conditions hold.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct MachineTransition {
    /// State it leaves; absent = from any state.
    pub from: Option<String>,
    /// State it enters.
    pub to: String,
    /// Conditions, in the obj:animate syntax: "speed > 0.1", "grounded", "!grounded".
    pub when: Vec<String>,
    /// Waits until this share of the current state has played (1 = its end).
    pub after: Option<f32>,
    /// Cross-fade, in seconds.
    #[reflect(range = 0.0..=100.0, clamp, unit = "s", step = 0.05)]
    pub fade: f32,
    /// The body keeps its speed and flows into the new clip at once, instead of mixing both clips during the fade.
    pub inertial: bool,
}

impl Default for MachineTransition {
    fn default() -> Self {
        Self { from: None, to: String::new(), when: Vec::new(), after: None, fade: 0.2, inertial: false }
    }
}

/// One value an event marker carries: exactly one of `number`, `text`, `flag` or `vector` is set.
#[derive(Clone, Debug, PartialEq, Reflect, Default)]
pub struct EventArg {
    /// Name the script reads the value by.
    pub name: String,
    /// A number.
    pub number: Option<f32>,
    /// A string.
    pub text: Option<String>,
    /// true or false.
    pub flag: Option<bool>,
    /// A place or a direction.
    pub vector: Option<Vec3>,
}

/// A named event at a time in a clip (seconds from its start), with the values it carries to scripts.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct AnimMarker {
    /// Clip it belongs to, by the animation's name.
    pub clip: String,
    /// When in the clip, in seconds from its start.
    #[reflect(range = 0.0..=f64::MAX, step = 0.05, unit = "s")]
    pub time: f32,
    /// Name scripts receive the event under.
    pub name: String,
    /// The values it carries.
    pub payload: Vec<EventArg>,
}

impl Default for AnimMarker {
    fn default() -> Self {
        Self { clip: String::new(), time: 0.0, name: String::new(), payload: Vec::new() }
    }
}

/// The animation of one object (the `animator` component): its state machine, its blend spaces and its event markers.
/// [`crate::animation`] plays it; a scene file (or the inspector, or a command) can change every part of it.
#[derive(Clone, Debug, PartialEq, Default, Reflect)]
pub struct AnimMachine {
    /// State it starts in (empty = no state yet, so nothing plays).
    pub initial: String,
    /// The states, in the order the editor and the file keep them.
    pub states: Vec<MachineState>,
    /// The transitions between them.
    pub transitions: Vec<MachineTransition>,
    /// Parameters that fall back to 0 when a transition fires (a trigger of the machine).
    pub triggers: Vec<String>,
    /// Event markers, per clip.
    pub events: Vec<AnimMarker>,
    /// Bones that follow other bones or objects. They work without states too.
    pub constraints: Vec<BoneConstraint>,
    /// Bones that swing: tails, hair, straps. They work without states too.
    pub springs: Vec<SpringBones>,
}

/// A machine with its clips resolved to the indices of the model that plays it.
#[derive(Clone, Debug, PartialEq)]
pub struct BuiltMachine {
    pub states: Vec<State>,
    pub transitions: Vec<Transition>,
    pub triggers: Vec<String>,
    pub initial: usize,
    /// Markers by clip index, sorted by time.
    pub markers: Vec<(usize, AnimMarker)>,
}

/// A problem with an authored machine: the field that is wrong and why.
fn bad(field: &str, why: String) -> String {
    format!("{field}: {why}")
}

impl AnimMachine {
    /// Checks what can be checked without a model: names, references between states, condition syntax and the limits.
    /// Whether a clip exists is checked when the machine is played ([`AnimMachine::build`]).
    pub fn check(&self) -> Result<(), String> {
        for (what, count, max) in [
            ("states", self.states.len(), MAX_STATES),
            ("transitions", self.transitions.len(), MAX_TRANSITIONS),
            ("events", self.events.len(), MAX_MARKERS),
            ("triggers", self.triggers.len(), MAX_STATES),
        ] {
            if count > max {
                return Err(bad(what, format!("{count} is more than the {max} a machine can have")));
            }
        }
        let mut layer_count = 0;
        for (i, s) in self.states.iter().enumerate() {
            layer_count += s.layers.len();
            if s.layers.len() > 32 || layer_count > 256 {
                return Err(bad(&format!("states[{i}].layers"), "at most 32 layers per state and 256 per machine".into()));
            }
            for (j, layer) in s.layers.iter().enumerate() {
                let at = format!("states[{i}].layers[{j}]");
                if layer.name.is_empty() || s.layers[..j].iter().any(|other| other.name == layer.name) {
                    return Err(bad(&format!("{at}.name"), "a layer needs a unique name in its state".into()));
                }
                if layer.clip.is_empty() {
                    return Err(bad(&format!("{at}.clip"), "a layer needs a clip".into()));
                }
                if !(0.0..=1.0).contains(&layer.weight) || !layer.speed.is_finite() || !(layer.fade >= 0.0 && layer.fade.is_finite()) {
                    return Err(bad(&at, "expected a weight in 0..1, finite speed and nonnegative finite fade".into()));
                }
                if layer.mask.len() > 256 || layer.mask.iter().any(String::is_empty) {
                    return Err(bad(&format!("{at}.mask"), "expected at most 256 nonempty bone names".into()));
                }
            }
            if s.name.is_empty() {
                return Err(bad(&format!("states[{i}].name"), "a state needs a name".into()));
            }
            if self.states.iter().take(i).any(|o| o.name == s.name) {
                return Err(bad(&format!("states[{i}].name"), format!("'{}' is used by another state", s.name)));
            }
            if !s.speed.is_finite() {
                return Err(bad(&format!("states[{i}].speed"), "must be a finite number".into()));
            }
            if let Some(b) = &s.blend_space {
                b.check(i)?;
            }
            let at = |field: &str| format!("states[{i}].{field}");
            if let Some(parent) = &s.parent {
                let Some(group) = self.state(parent) else {
                    return Err(bad(&at("parent"), format!("'{parent}' is not a state (states: {})", self.state_names())));
                };
                if group.clip.is_some() || group.blend_space.is_some() {
                    return Err(bad(&at("parent"), format!("'{parent}' plays something itself, so it cannot be a group")));
                }
                let mut up = Some(group);
                for _ in 0..self.states.len() {
                    up = up.and_then(|g| self.state(g.parent.as_ref()?));
                }
                if up.is_some() {
                    return Err(bad(&at("parent"), "the groups are inside each other in a circle".into()));
                }
            }
            if let Some(start) = &s.start
                && self.state(start).is_none_or(|c| c.parent.as_ref() != Some(&s.name))
            {
                return Err(bad(&at("start"), format!("'{start}' is not a state of this group")));
            }
        }
        crate::bones::check(&self.springs, &self.constraints)?;
        if !self.initial.is_empty() && !self.states.iter().any(|s| s.name == self.initial) {
            return Err(bad("initial", format!("'{}' is not a state (states: {})", self.initial, self.state_names())));
        }
        for (i, t) in self.transitions.iter().enumerate() {
            let known = |name: &str| self.states.iter().any(|s| s.name == name);
            if let Some(from) = &t.from
                && !known(from)
            {
                return Err(bad(&format!("transitions[{i}].from"), format!("'{}' is not a state (states: {})", from, self.state_names())));
            }
            if !known(&t.to) {
                return Err(bad(&format!("transitions[{i}].to"), format!("'{}' is not a state (states: {})", t.to, self.state_names())));
            }
            for (j, c) in t.when.iter().enumerate() {
                Condition::parse(c).map_err(|e| bad(&format!("transitions[{i}].when[{j}]"), e))?;
            }
            for (what, v) in [("after", t.after), ("fade", Some(t.fade))] {
                if let Some(v) = v
                    && !v.is_finite()
                {
                    return Err(bad(&format!("transitions[{i}].{what}"), "must be a finite number".into()));
                }
            }
            if t.when.is_empty() && t.after.is_none() {
                return Err(bad(
                    &format!("transitions[{i}]"),
                    "needs a condition (`when`) or a share of the state (`after`, 1 = its end)".into(),
                ));
            }
        }
        for (i, m) in self.events.iter().enumerate() {
            if m.clip.is_empty() {
                return Err(bad(&format!("events[{i}].clip"), "a marker needs the clip it is in".into()));
            }
            if m.name.is_empty() {
                return Err(bad(&format!("events[{i}].name"), "a marker needs a name".into()));
            }
            if !m.time.is_finite() || m.time < 0.0 {
                return Err(bad(&format!("events[{i}].time"), "must be a finite time at or after the start".into()));
            }
            if m.payload.len() > MAX_PAYLOAD {
                return Err(bad(
                    &format!("events[{i}].payload"),
                    format!("{} values is more than the {MAX_PAYLOAD} a marker can carry", m.payload.len()),
                ));
            }
            for (j, a) in m.payload.iter().enumerate() {
                let at = format!("events[{i}].payload[{j}]");
                let set = [a.number.is_some(), a.text.is_some(), a.flag.is_some(), a.vector.is_some()];
                if a.name.is_empty() {
                    return Err(bad(&at, "a value needs a name".into()));
                }
                if set.iter().filter(|s| **s).count() != 1 {
                    return Err(bad(&at, "set exactly one of `number`, `text`, `flag` or `vector`".into()));
                }
                if let Some(x) = a.number
                    && !x.is_finite()
                {
                    return Err(bad(&format!("{at}.number"), "must be a finite number".into()));
                }
                if let Some(v) = a.vector
                    && !v.is_finite()
                {
                    return Err(bad(&format!("{at}.vector"), "must be a finite vector".into()));
                }
            }
        }
        Ok(())
    }

    pub fn state(&self, name: &str) -> Option<&MachineState> {
        self.states.iter().find(|s| s.name == name)
    }

    /// Has bones to move but no clips to play: scripts do that.
    pub fn only_bones(&self) -> bool {
        self.states.is_empty() && !(self.springs.is_empty() && self.constraints.is_empty())
    }

    fn state_names(&self) -> String {
        if self.states.is_empty() {
            return "none".into();
        }
        self.states.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")
    }

    /// The clips the machine needs, in the order it names them.
    pub fn clip_names(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for s in &self.states {
            for clip in s
                .clip
                .iter()
                .chain(s.blend_space.iter().flat_map(|b| b.samples.iter().map(|x| &x.clip)))
                .chain(s.layers.iter().map(|l| &l.clip))
            {
                if !clip.is_empty() && !out.contains(&clip.as_str()) {
                    out.push(clip);
                }
            }
        }
        for m in &self.events {
            if !m.clip.is_empty() && !out.contains(&m.clip.as_str()) {
                out.push(&m.clip);
            }
        }
        out
    }

    /// The runtime machine, with every clip resolved by `clip` (a clip name to the model's index). Fails on a clip the
    /// model does not have, so a saved machine that names an animation the model lost says which.
    pub fn build(&self, clip: &dyn Fn(&str) -> Option<usize>) -> Result<BuiltMachine, String> {
        self.check()?;
        let resolve = |name: &str, field: &str| {
            if name.is_empty() {
                return Err(bad(field, "names no clip".into()));
            }
            clip(name).ok_or_else(|| bad(field, format!("the model has no animation '{name}'")))
        };
        let index_of = |name: &str| self.states.iter().position(|s| s.name == name).expect("a state the machine checked");
        let mut states = Vec::with_capacity(self.states.len());
        for (i, s) in self.states.iter().enumerate() {
            let at = format!("states[{i}]");
            let motion = match (&s.clip, &s.blend_space) {
                (Some(name), None) => Motion::Clip(resolve(name, &format!("{at}.clip"))?),
                (None, Some(b)) if b.samples.iter().any(|x| x.state.is_some()) => self.tree(b, &at, &resolve, 0)?,
                (None, Some(b)) => {
                    if let Some(y) = &b.y {
                        let mut points = Vec::with_capacity(b.samples.len());
                        for sample in &b.samples {
                            points.push((sample.x, sample.y, resolve(&sample.clip, &format!("{at}.blend_space.samples"))?));
                        }
                        Motion::Blend2D { x: b.x.clone(), y: y.clone(), points }
                    } else {
                        let mut points = Vec::with_capacity(b.samples.len());
                        for sample in &b.samples {
                            points.push((sample.x, resolve(&sample.clip, &format!("{at}.blend_space.samples"))?));
                        }
                        Motion::Blend { param: b.x.clone(), points }
                    }
                }
                (Some(_), Some(_)) => return Err(bad(&at, "plays a clip and a blend space; set one of them".into())),
                (None, None) => match self.states.iter().position(|c| c.parent.as_ref() == Some(&s.name)) {
                    Some(first) => Motion::Group { start: s.start.as_deref().map_or(first, index_of), remember: s.remember },
                    None => return Err(bad(&at, "plays nothing: set `clip` or `blend_space`".into())),
                },
            };
            for (j, layer) in s.layers.iter().enumerate() {
                resolve(&layer.clip, &format!("{at}.layers[{j}].clip"))?;
            }
            let parent = s.parent.as_deref().map(index_of);
            states.push(State { name: s.name.clone(), motion, speed: s.speed, looping: s.looping, parent });
        }
        if states.is_empty() {
            return Err("the animator has no states".into());
        }
        let mut transitions = Vec::with_capacity(self.transitions.len());
        for (i, t) in self.transitions.iter().enumerate() {
            let when = t
                .when
                .iter()
                .enumerate()
                .map(|(j, c)| Condition::parse(c).map_err(|e| bad(&format!("transitions[{i}].when[{j}]"), e)))
                .collect::<Result<Vec<_>, _>>()?;
            let from = t.from.as_deref().map(index_of);
            transitions.push(Transition { from, to: index_of(&t.to), when, after: t.after, fade: t.fade, inertial: t.inertial });
        }
        if self.initial.is_empty() {
            return Err("the animator needs `initial`: the state it starts in".into());
        }
        let initial = states.iter().position(|s| s.name == self.initial).expect("a state the machine checked");
        let mut markers: Vec<(usize, AnimMarker)> = Vec::with_capacity(self.events.len());
        for m in &self.events {
            markers.push((resolve(&m.clip, "events.clip")?, m.clone()));
        }
        markers.sort_by(|a, b| a.1.time.total_cmp(&b.1.time));
        Ok(BuiltMachine { states, transitions, triggers: self.triggers.clone(), initial, markers })
    }

    /// A blend with other states in it.
    fn tree(
        &self,
        b: &BlendSpace,
        at: &str,
        resolve: &dyn Fn(&str, &str) -> Result<usize, String>,
        depth: usize,
    ) -> Result<Motion, String> {
        let at = format!("{at}.blend_space.samples");
        if depth > 8 {
            return Err(bad(&at, "blends inside blends go more than 8 deep, or in a circle".into()));
        }
        let mut points = Vec::with_capacity(b.samples.len());
        for sample in &b.samples {
            let motion = match &sample.state {
                None => Motion::Clip(resolve(&sample.clip, &at)?),
                Some(name) => {
                    let s =
                        self.state(name).ok_or_else(|| bad(&at, format!("'{name}' is not a state (states: {})", self.state_names())))?;
                    match (&s.clip, &s.blend_space) {
                        (Some(clip), _) => Motion::Clip(resolve(clip, &at)?),
                        (None, Some(inner)) => self.tree(inner, &at, resolve, depth + 1)?,
                        (None, None) => return Err(bad(&at, format!("'{name}' plays nothing itself"))),
                    }
                }
            };
            points.push((sample.x, sample.y, motion));
        }
        if b.y.is_none() {
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        Ok(Motion::Tree { x: b.x.clone(), y: b.y.clone(), points })
    }
}

impl BlendSpace {
    fn check(&self, state: usize) -> Result<(), String> {
        if self.x.is_empty() {
            return Err(bad(&format!("states[{state}].blend_space.x"), "a blend space needs the parameter of its axis".into()));
        }
        if let Some(y) = &self.y
            && *y == self.x
        {
            return Err(bad(&format!("states[{state}].blend_space.y"), "the two axes must name different parameters".into()));
        }
        if self.samples.is_empty() {
            return Err(bad(&format!("states[{state}].blend_space.samples"), "a blend space needs at least one sample".into()));
        }
        if self.samples.len() > MAX_SAMPLES {
            return Err(bad(
                &format!("states[{state}].blend_space.samples"),
                format!("{} is more than the {MAX_SAMPLES} a blend space can have", self.samples.len()),
            ));
        }
        for (i, s) in self.samples.iter().enumerate() {
            let at = format!("states[{state}].blend_space.samples[{i}]");
            if !s.x.is_finite() || !s.y.is_finite() {
                return Err(bad(&at, "the coordinates must be finite numbers".into()));
            }
            if s.clip.is_empty() && s.state.is_none() {
                return Err(bad(&format!("{at}.clip"), "a sample names the clip it plays".into()));
            }
            if self.samples.iter().take(i).any(|o| o.x == s.x && o.y == s.y) {
                return Err(bad(&at, "another sample is at the same place".into()));
            }
        }
        Ok(())
    }
}

/// Inverse kinematics of one bone chain, applied after the clips.
#[derive(Clone, Debug, PartialEq)]
pub enum Ik {
    /// `upper` and `lower` bend so that `end` reaches `target` (world space); `pole` is where the knee / elbow points.
    TwoBone { upper: usize, lower: usize, end: usize, target: Vec3, pole: Option<Vec3>, weight: f32 },
    /// A bone turns its `axis` (its own space) to `target`, at most `limit` radians away from the clip.
    LookAt { bone: usize, axis: Vec3, target: Vec3, limit: f32, weight: f32 },
    /// A chain of any length bends so that its last bone reaches `target`; the middle leans to `pole`.
    Chain { bones: Vec<usize>, target: Vec3, pole: Option<Vec3>, weight: f32 },
    /// A chain lies along a line in world space, starting `offset` metres from its beginning. `twist` radians are
    /// spread over the bones.
    Curve { bones: Vec<usize>, line: std::sync::Arc<[Vec3]>, offset: f32, twist: f32, weight: f32 },
}

/// The most bones one chain may have.
pub const MAX_CHAIN: usize = 128;

/// New places of the joints of a chain whose first joint stays and whose last one goes to `target` (FABRIK). The
/// distances between the joints stay.
pub fn solve_chain(joints: &[Vec3], target: Vec3, pole: Option<Vec3>) -> Vec<Vec3> {
    let mut out = joints.to_vec();
    let last = joints.len().saturating_sub(1);
    if last == 0 || !target.is_finite() || joints.iter().any(|p| !p.is_finite()) {
        return out;
    }
    let lengths: Vec<f32> = joints.windows(2).map(|w| w[0].distance(w[1])).collect();
    let (root, total) = (joints[0], lengths.iter().sum::<f32>());
    let reach = target - root;
    if total < 1e-6 {
        return out;
    }
    let place = |from: Vec3, toward: Vec3, length: f32, spare: Vec3| from + (toward - from).normalize_or(spare) * length;
    if reach.length() >= total {
        let dir = reach.normalize();
        for i in 0..last {
            out[i + 1] = out[i] + dir * lengths[i];
        }
        return out;
    }
    // Joints on one line with the target would only fold back on it: they start as an arc of the right length.
    let line = reach.normalize_or((joints[last] - root).normalize_or(Vec3::Y));
    let aside = |p: Vec3| (p - root) - line * (p - root).dot(line);
    if joints.iter().all(|&p| aside(p).length() < total * 1e-3) {
        let side = pole.map(aside).and_then(Vec3::try_normalize).unwrap_or_else(|| line.any_orthonormal_vector());
        // Half the angle of the arc: sin(x) / x is the distance over the length.
        let (mut low, mut high) = (0.0f32, std::f32::consts::PI);
        for _ in 0..24 {
            let x = (low + high) * 0.5;
            if x.sin() / x > reach.length() / total { low = x } else { high = x }
        }
        let (half, mut walked) = (low.max(1e-3), 0.0);
        let radius = total / (2.0 * half);
        for i in 1..last {
            walked += lengths[i - 1];
            let angle = walked / radius - half;
            out[i] = root + line * radius * (angle.sin() + half.sin()) + side * radius * (angle.cos() - half.cos());
        }
    }
    for _ in 0..32 {
        out[last] = target;
        for i in (0..last).rev() {
            out[i] = place(out[i + 1], out[i], lengths[i], -line);
        }
        out[0] = root;
        for i in 0..last {
            out[i + 1] = place(out[i], out[i + 1], lengths[i], line);
        }
        if out[last].distance_squared(target) < (total * 1e-4).powi(2) {
            break;
        }
    }
    // The whole chain may still turn about the line between its ends: that is where the pole comes in.
    if let Some(pole) = pole.filter(|p| p.is_finite()) {
        let axis = (out[last] - root).normalize_or(line);
        let out_of = |p: Vec3| (p - root) - axis * (p - root).dot(axis);
        let lean = out[1..last].iter().map(|&p| out_of(p)).sum::<Vec3>();
        if let (Some(from), Some(to)) = (lean.try_normalize(), out_of(pole).try_normalize()) {
            let q = Quat::from_axis_angle(axis, axis.dot(from.cross(to)).atan2(from.dot(to)));
            for p in &mut out[1..last] {
                *p = root + q * (*p - root);
            }
        }
    }
    out
}

/// Puts the joints of a chain on a line. The distances between the joints stay; behind the end the chain goes on
/// straight. `None` = there is no line.
pub fn lay_chain(joints: &[Vec3], line: &[Vec3], offset: f32) -> Option<Vec<Vec3>> {
    let mut points = line.to_vec();
    points.dedup_by(|a, b| a.distance_squared(*b) < 1e-10);
    let [.., before, end] = points[..] else { return None };
    let length: f32 = joints.windows(2).map(|w| w[0].distance(w[1])).sum();
    points.push(end + (end - before).normalize() * (length + offset.abs()) * 2.0);
    // The first joint, by the way along the line.
    let (mut segment, mut left) = (0, offset.max(0.0));
    while segment + 2 < points.len() && left > points[segment].distance(points[segment + 1]) {
        left -= points[segment].distance(points[segment + 1]);
        segment += 1;
    }
    let mut at = points[segment] + (points[segment + 1] - points[segment]).normalize() * left;
    let mut out = vec![at];
    for pair in joints.windows(2) {
        let bone = pair[0].distance(pair[1]);
        let mut start = at;
        // The first place on the rest of the line that is one bone away.
        loop {
            let to = points[segment + 1];
            if to.distance(at) >= bone || segment + 2 == points.len() {
                let (d, f) = (to - start, start - at);
                let (a, b, c) = (d.length_squared(), f.dot(d), f.length_squared() - bone * bone);
                let t = if a > 1e-12 { (-b + (b * b - a * c).max(0.0).sqrt()) / a } else { 0.0 };
                at = start + d * t.clamp(0.0, 1.0);
                break;
            }
            segment += 1;
            start = to;
        }
        out.push(at);
    }
    Some(out)
}

/// World-space turns of the upper and the lower bone that bring `end` to `target`. The lower turn includes the upper.
pub fn solve_two_bone(root: Vec3, mid: Vec3, end: Vec3, target: Vec3, pole: Option<Vec3>) -> (Quat, Quat) {
    let (a, b) = (mid.distance(root), end.distance(mid));
    let reach = target - root;
    let (least, most) = ((a - b).abs() + 1e-4, a + b - 1e-4);
    // Bones too short to bend, or a place that is no number (`<=` is false for NaN): nothing to solve.
    if !(least <= most && reach.length() >= 1e-5 && reach.is_finite()) {
        return (Quat::IDENTITY, Quat::IDENTITY);
    }
    let d = reach.length().clamp(least, most);
    let dir = reach.normalize();
    // The direction in which the joint sticks out, at a right angle to the line to the target.
    let out = |p: Vec3| p - dir * p.dot(dir);
    let mut bend = out(pole.unwrap_or(mid) - root);
    if bend.length_squared() < 1e-8 {
        bend = out(mid - root);
    }
    let bend = if bend.length_squared() < 1e-8 { dir.any_orthonormal_vector() } else { bend.normalize() };
    // Law of cosines: where the joint lies along the line.
    let along = (a * a - b * b + d * d) / (2.0 * d);
    let height = (a * a - along * along).max(0.0).sqrt();
    let new_mid = root + dir * along + bend * height;
    let new_end = root + dir * d;
    let upper = Quat::from_rotation_arc((mid - root).normalize(), (new_mid - root).normalize());
    let lower_dir = upper * (end - mid).normalize();
    let lower = Quat::from_rotation_arc(lower_dir, (new_end - new_mid).normalize()) * upper;
    (upper, lower)
}

/// The world-space turn that points `forward` at `target`, limited and weighted.
pub fn solve_look_at(from: Vec3, forward: Vec3, target: Vec3, limit: f32, weight: f32) -> Quat {
    let (Some(f), Some(to)) = (forward.try_normalize(), (target - from).try_normalize()) else { return Quat::IDENTITY };
    let (axis, angle) = Quat::from_rotation_arc(f, to).to_axis_angle();
    Quat::from_axis_angle(axis, angle.min(limit.max(0.0)) * weight.clamp(0.0, 1.0))
}

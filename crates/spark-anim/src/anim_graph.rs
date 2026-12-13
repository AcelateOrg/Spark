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
}

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub name: String,
    pub motion: Motion,
    pub speed: f32,
    pub looping: bool,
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
}

/// A state machine of one model instance.
#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    pub states: Vec<State>,
    pub transitions: Vec<Transition>,
    pub params: BTreeMap<String, f32>,
    /// Parameters that fall back to 0 when a transition uses them.
    pub triggers: Vec<String>,
    pub current: usize,
}

impl Machine {
    /// Every parameter named by a blend or a condition exists (0 at first).
    pub fn new(states: Vec<State>, transitions: Vec<Transition>, triggers: Vec<String>, initial: usize) -> Self {
        let mut params: BTreeMap<String, f32> = triggers.iter().map(|t| (t.clone(), 0.0)).collect();
        for s in &states {
            match &s.motion {
                Motion::Blend { param, .. } => {
                    params.insert(param.clone(), 0.0);
                }
                Motion::Blend2D { x, y, .. } => {
                    params.insert(x.clone(), 0.0);
                    params.insert(y.clone(), 0.0);
                }
                Motion::Clip(_) => {}
            }
        }
        for c in transitions.iter().flat_map(|t| &t.when) {
            params.insert(c.param.clone(), 0.0);
        }
        Self { states, transitions, params, triggers, current: initial }
    }

    /// The transition to take now; `progress` is how much of the current state has played (0..1, 1 = done once).
    pub fn step(&mut self, progress: f32) -> Option<(usize, f32)> {
        let t = self.transitions.iter().find(|t| {
            t.from.is_none_or(|f| f == self.current)
                && (t.to != self.current || t.from.is_some())
                && t.after.is_none_or(|a| progress >= a)
                && t.when.iter().all(|c| c.holds(self.params.get(&c.param).copied().unwrap_or(0.0)))
        })?;
        let (to, fade) = (t.to, t.fade);
        for c in &t.when {
            if self.triggers.contains(&c.param) {
                self.params.insert(c.param.clone(), 0.0);
            }
        }
        self.current = to;
        Some((to, fade))
    }

    /// The clips of a state with their weights (sum 1).
    pub fn weights(&self, state: usize) -> Vec<(usize, f32)> {
        match &self.states[state].motion {
            Motion::Clip(c) => vec![(*c, 1.0)],
            Motion::Blend { param, points } => {
                let v = self.params.get(param).copied().unwrap_or(0.0);
                let Some(next) = points.iter().position(|p| p.0 >= v) else { return vec![(points[points.len() - 1].1, 1.0)] };
                if next == 0 || points[next].0 == v {
                    return vec![(points[next].1, 1.0)];
                }
                let (a, b) = (points[next - 1], points[next]);
                let k = (v - a.0) / (b.0 - a.0);
                vec![(a.1, 1.0 - k), (b.1, k)]
            }
            Motion::Blend2D { x, y, points } => {
                let (x, y) = (self.params.get(x).copied().unwrap_or(0.0), self.params.get(y).copied().unwrap_or(0.0));
                let mut weights = BTreeMap::<usize, f64>::new();
                for &(px, py, clip) in points {
                    let distance = (f64::from(x) - f64::from(px)).powi(2) + (f64::from(y) - f64::from(py)).powi(2);
                    if distance < 1e-12 {
                        return vec![(clip, 1.0)];
                    }
                    *weights.entry(clip).or_default() += 1.0 / distance;
                }
                let total: f64 = weights.values().sum();
                weights.into_iter().map(|(clip, weight)| (clip, (weight / total) as f32)).collect()
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// The authored form: a state machine, blend spaces and event markers as data of an object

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
}

impl Default for BlendSample {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0, clip: String::new() }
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

/// One state of the machine: a clip, or a blend space.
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
}

impl Default for MachineState {
    fn default() -> Self {
        Self { name: String::new(), clip: None, blend_space: None, speed: 1.0, looping: true, layers: Vec::new() }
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
}

impl Default for MachineTransition {
    fn default() -> Self {
        Self { from: None, to: String::new(), when: Vec::new(), after: None, fade: 0.2 }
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
        }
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
        let mut states = Vec::with_capacity(self.states.len());
        for (i, s) in self.states.iter().enumerate() {
            let at = format!("states[{i}]");
            let motion = match (&s.clip, &s.blend_space) {
                (Some(name), None) => Motion::Clip(resolve(name, &format!("{at}.clip"))?),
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
                (None, None) => return Err(bad(&at, "plays nothing: set `clip` or `blend_space`".into())),
            };
            for (j, layer) in s.layers.iter().enumerate() {
                resolve(&layer.clip, &format!("{at}.layers[{j}].clip"))?;
            }
            states.push(State { name: s.name.clone(), motion, speed: s.speed, looping: s.looping });
        }
        if states.is_empty() {
            return Err("the animator has no states".into());
        }
        let index_of = |name: &str| states.iter().position(|s| s.name == name).expect("a state the machine checked");
        let mut transitions = Vec::with_capacity(self.transitions.len());
        for (i, t) in self.transitions.iter().enumerate() {
            let when = t
                .when
                .iter()
                .enumerate()
                .map(|(j, c)| Condition::parse(c).map_err(|e| bad(&format!("transitions[{i}].when[{j}]"), e)))
                .collect::<Result<Vec<_>, _>>()?;
            transitions.push(Transition { from: t.from.as_deref().map(index_of), to: index_of(&t.to), when, after: t.after, fade: t.fade });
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
            if s.clip.is_empty() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditions() {
        let c = |t: &str| Condition::parse(t).unwrap();
        assert!(c("speed > 0.5").holds(1.0) && !c("speed>0.5").holds(0.5));
        assert!(c("a >= 1").holds(1.0) && c("a <= 1").holds(1.0) && c("a == true").holds(1.0) && c("a ~= 2").holds(1.0));
        assert!(c("on").holds(1.0) && !c("on").holds(0.0) && c("!on").holds(0.0));
        for bad in ["", "speed >", "> 1", "a b", "x > fast", "x > inf"] {
            assert!(Condition::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_machine_moves_and_uses_up_triggers() {
        let state = |name: &str, clip| State { name: name.into(), motion: Motion::Clip(clip), speed: 1.0, looping: true };
        let t = |from, to, when: &str, after| Transition {
            from,
            to,
            when: if when.is_empty() { vec![] } else { vec![Condition::parse(when).unwrap()] },
            after,
            fade: 0.2,
        };
        let mut m = Machine::new(
            vec![state("idle", 0), state("walk", 1), state("hit", 2)],
            vec![
                t(None, 2, "hit", None),
                t(Some(0), 1, "speed > 0.1", None),
                t(Some(1), 0, "speed <= 0.1", None),
                t(Some(2), 0, "", Some(1.0)),
            ],
            vec!["hit".into()],
            0,
        );
        assert_eq!(m.step(0.0), None);
        m.params.insert("speed".into(), 1.0);
        assert_eq!(m.step(0.0), Some((1, 0.2)));
        m.params.insert("hit".into(), 1.0);
        assert_eq!(m.step(0.0), Some((2, 0.2)));
        assert_eq!(m.params["hit"], 0.0, "used up");
        assert_eq!(m.step(0.5), None, "waits for the end of the clip");
        assert_eq!(m.step(1.0), Some((0, 0.2)));
    }

    #[test]
    fn blends_between_neighbours() {
        let motion = Motion::Blend { param: "v".into(), points: vec![(0.0, 7), (2.0, 8), (4.0, 9)] };
        let mut m = Machine::new(vec![State { name: "move".into(), motion, speed: 1.0, looping: true }], vec![], vec![], 0);
        for (v, want) in [
            (-1.0, vec![(7, 1.0)]),
            (1.0, vec![(7, 0.5), (8, 0.5)]),
            (2.0, vec![(8, 1.0)]),
            (3.5, vec![(8, 0.25), (9, 0.75)]),
            (9.0, vec![(9, 1.0)]),
        ] {
            m.params.insert("v".into(), v);
            assert_eq!(m.weights(0), want, "{v}");
        }
    }

    #[test]
    fn two_bones_reach_their_target() {
        let (root, mid, end) = (Vec3::new(0.0, 2.0, 0.0), Vec3::new(0.0, 1.0, 0.1), Vec3::new(0.0, 0.0, 0.0));
        for target in [Vec3::new(0.5, 0.8, 0.4), Vec3::new(-1.0, 1.5, 0.2), Vec3::new(0.0, 0.5, 0.0)] {
            let (u, l) = solve_two_bone(root, mid, end, target, Some(Vec3::new(0.0, 1.0, 5.0)));
            let new_mid = root + u * (mid - root);
            let new_end = new_mid + l * (end - mid);
            assert!(new_end.distance(target) < 1e-3, "{target}: {new_end}");
            assert!((new_mid.distance(root) - mid.distance(root)).abs() < 1e-4);
            assert!(new_mid.z > 0.0, "the knee points to the pole");
        }
        // Too far away: stretched towards it, finite.
        let (u, l) = solve_two_bone(root, mid, end, Vec3::new(50.0, 2.0, 0.0), None);
        let new_end = root + u * (mid - root) + l * (end - mid);
        assert!(new_end.is_finite() && new_end.x > 1.9);
        assert_eq!(solve_two_bone(root, root, end, Vec3::ONE, None), (Quat::IDENTITY, Quat::IDENTITY));
        // A model scaled to almost nothing, and places that are no numbers.
        let tiny = Vec3::Y * 5e-5;
        assert_eq!(solve_two_bone(Vec3::ZERO, tiny, tiny * 2.0, Vec3::X, None), (Quat::IDENTITY, Quat::IDENTITY));
        assert_eq!(solve_two_bone(root, mid, end, Vec3::NAN, None), (Quat::IDENTITY, Quat::IDENTITY));
        assert_eq!(solve_two_bone(Vec3::NAN, mid, end, Vec3::X, None), (Quat::IDENTITY, Quat::IDENTITY));
    }

    #[test]
    fn look_at_turns_and_stops_at_its_limit() {
        let q = solve_look_at(Vec3::ZERO, Vec3::NEG_Z, Vec3::X * 3.0, 10.0, 1.0);
        assert!((q * Vec3::NEG_Z).distance(Vec3::X) < 1e-5);
        let q = solve_look_at(Vec3::ZERO, Vec3::NEG_Z, Vec3::X * 3.0, 0.5, 1.0);
        assert!(((q * Vec3::NEG_Z).angle_between(Vec3::NEG_Z) - 0.5).abs() < 1e-4);
        assert_eq!(solve_look_at(Vec3::ONE, Vec3::ZERO, Vec3::X, 1.0, 1.0), Quat::IDENTITY);
    }

    #[test]
    fn an_authored_machine_builds_and_refuses_what_it_cannot_play() {
        let clip = |name: &str| ["Idle", "Walk", "Run", "Hit"].iter().position(|c| *c == name);
        let space = BlendSpace {
            x: "speed".into(),
            y: Some("strafe".into()),
            samples: vec![BlendSample { x: 0.0, y: 0.0, clip: "Idle".into() }, BlendSample { x: 2.0, y: 0.0, clip: "Run".into() }],
        };
        let mut m = AnimMachine {
            initial: "move".into(),
            states: vec![
                MachineState { name: "move".into(), blend_space: Some(space), ..MachineState::default() },
                MachineState { name: "hit".into(), clip: Some("Hit".into()), looping: false, ..MachineState::default() },
            ],
            transitions: vec![MachineTransition { to: "hit".into(), when: vec!["damage > 0".into()], ..MachineTransition::default() }],
            triggers: vec!["damage".into()],
            events: vec![AnimMarker {
                clip: "Hit".into(),
                time: 0.25,
                name: "impact".into(),
                payload: vec![
                    EventArg { name: "damage".into(), number: Some(10.0), ..EventArg::default() },
                    EventArg { name: "surface".into(), text: Some("metal".into()), ..EventArg::default() },
                ],
            }],
        };
        assert_eq!(m.check(), Ok(()));
        assert_eq!(m.clip_names(), ["Idle", "Run", "Hit"], "the clips the machine needs, each once");
        let built = m.build(&clip).unwrap();
        assert_eq!((built.initial, built.states.len(), built.transitions.len()), (0, 2, 1));
        assert!(matches!(built.states[0].motion, Motion::Blend2D { .. }), "the two axes become a 2D blend");
        // The payload travels with the marker, and the axes are parameters a condition may use and a script may set.
        assert_eq!(built.markers.len(), 1);
        assert_eq!(built.markers[0].1.name, "impact");
        assert_eq!(built.markers[0].1.payload[0].name, "damage");
        let machine = Machine::new(built.states, built.transitions, built.triggers, built.initial);
        assert!(machine.params.contains_key("strafe") && machine.params.contains_key("damage"));

        // Refused: a clip the model does not have, a state that plays nothing, an unknown target state, a marker
        // outside its clip, a payload value with two kinds, a blend sample on two clips at one place.
        let mut bad = m.clone();
        bad.states[1].clip = Some("Dance".into());
        assert!(bad.build(&clip).unwrap_err().contains("Dance"), "the error names the missing clip");
        bad = m.clone();
        bad.states[1].clip = None;
        assert!(bad.build(&clip).unwrap_err().contains("plays nothing"));
        bad = m.clone();
        bad.transitions[0].to = "dance".into();
        assert!(bad.check().unwrap_err().contains("'dance' is not a state"));
        bad = m.clone();
        bad.events[0].clip = "Dance".into();
        assert!(bad.build(&clip).unwrap_err().contains("Dance"));
        bad = m.clone();
        bad.events[0].payload[0].text = Some("two kinds".into());
        assert!(bad.check().unwrap_err().contains("exactly one"));
        bad = m.clone();
        if let Some(space) = bad.states[0].blend_space.as_mut() {
            space.samples[1].x = 0.0;
        }
        assert!(bad.check().unwrap_err().contains("another sample"));
        bad = m.clone();
        bad.initial = "gone".into();
        assert!(bad.check().unwrap_err().contains("'gone' is not a state"));

        // The defaults are a machine that can be filled in: empty, and nothing to play yet.
        let empty = AnimMachine::default();
        assert_eq!(empty.check(), Ok(()));
        assert!(empty.build(&clip).is_err(), "an empty machine says so when it is played");
        m.initial = String::new();
        assert!(m.check().is_ok(), "a machine without an initial state is still saved while it is authored");
    }
}

//! Gamepads through the browser's Gamepad API. A page sees a pad only after the player has pressed a button on it.

use spark_core::{Input, PadAxis, PadButton, rumble::Rumble};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Gamepad, GamepadButton, GamepadMappingType};

/// Buttons of the "standard" layout, in its order. Triggers (6 and 7) are read as axes.
const BUTTONS: [(u32, PadButton); 14] = [
    (0, PadButton::A),
    (1, PadButton::B),
    (2, PadButton::X),
    (3, PadButton::Y),
    (4, PadButton::LB),
    (5, PadButton::RB),
    (8, PadButton::Back),
    (9, PadButton::Start),
    (10, PadButton::LStick),
    (11, PadButton::RStick),
    (12, PadButton::Up),
    (13, PadButton::Down),
    (14, PadButton::Left),
    (15, PadButton::Right),
];
const TRIGGERS: [(u32, PadAxis); 2] = [(6, PadAxis::LT), (7, PadAxis::RT)];
/// The browser counts Y down.
const STICKS: [(u32, PadAxis, f32); 4] =
    [(0, PadAxis::LeftX, 1.0), (1, PadAxis::LeftY, -1.0), (2, PadAxis::RightX, 1.0), (3, PadAxis::RightY, -1.0)];

/// What a pad last reported, to pass on changes only.
struct Pad {
    id: usize,
    buttons: [bool; BUTTONS.len()],
    triggers: [f32; TRIGGERS.len()],
    sticks: [f32; STICKS.len()],
}

/// Polls connected gamepads into [`Input`].
#[derive(Default)]
pub struct Gamepads {
    pads: Vec<Pad>,
    /// Vibrations that still play, with the time they end (milliseconds).
    playing: Vec<(Rumble, f64)>,
}

impl Gamepads {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn init(&mut self, input: &mut Input) {
        self.poll(input);
    }

    /// Call once per frame, before the game update.
    pub fn poll(&mut self, input: &mut Input) {
        let list = connected();
        self.pads.retain(|p| {
            let there = list.iter().any(|(id, _)| *id == p.id);
            if !there {
                log::info!("gamepad disconnected");
                input.pad_disconnected(p.id);
            }
            there
        });
        for (id, pad) in &list {
            let at = self.pads.iter().position(|p| p.id == *id).unwrap_or_else(|| {
                log::info!("gamepad connected: {}", pad.id());
                input.pad_connected(*id, pad.id());
                self.pads.push(Pad { id: *id, buttons: Default::default(), triggers: Default::default(), sticks: Default::default() });
                self.pads.len() - 1
            });
            self.pads[at].read(pad, input);
        }
        self.play(input, &list);
    }

    /// A browser plays one effect at a time on a pad: when the set of vibrations changes, their sum starts anew.
    fn play(&mut self, input: &mut Input, list: &[(usize, Gamepad)]) {
        let (stop, start) = input.take_rumbles();
        let now = web_sys::window().and_then(|w| w.performance()).map_or(0.0, |p| p.now());
        let mut changed = stop.clone();
        self.playing.retain(|(r, end)| {
            let keep = *end > now && !stop.contains(&r.pad);
            if !keep {
                changed.push(r.pad);
            }
            keep
        });
        for r in start {
            changed.push(r.pad);
            self.playing.push((r, now + f64::from(r.seconds) * 1000.0));
        }
        for (id, pad) in list.iter().filter(|(id, _)| changed.contains(id)) {
            let mine = self.playing.iter().filter(|(r, _)| r.pad == *id);
            let (low, high, end) = mine.fold((0.0, 0.0, now), |(l, h, e), (r, end)| (l + r.low, h + r.high, end.max(e)));
            vibrate(pad, low.min(1.0), high.min(1.0), end - now);
        }
    }
}

impl Pad {
    fn read(&mut self, pad: &Gamepad, input: &mut Input) {
        let buttons = pad.buttons();
        let button = |i: u32| buttons.get(i).dyn_into::<GamepadButton>().ok();
        for ((i, name), was) in BUTTONS.iter().zip(&mut self.buttons) {
            let down = button(*i).is_some_and(|b| b.pressed());
            if down != *was {
                *was = down;
                input.pad_button_event(self.id, *name, down);
            }
        }
        for ((i, name), was) in TRIGGERS.iter().zip(&mut self.triggers) {
            let value = button(*i).map_or(0.0, |b| b.value() as f32).clamp(0.0, 1.0);
            if value != *was {
                *was = value;
                input.pad_axis_event(self.id, *name, value);
            }
        }
        let axes = pad.axes();
        for ((i, name, sign), was) in STICKS.iter().zip(&mut self.sticks) {
            let value = (axes.get(*i).as_f64().unwrap_or(0.0) as f32 * sign).clamp(-1.0, 1.0);
            if value != *was {
                *was = value;
                input.pad_axis_event(self.id, *name, value);
            }
        }
    }
}

/// Pads with a known layout. The others have their buttons in an order nobody can tell.
fn connected() -> Vec<(usize, Gamepad)> {
    let Some(list) = web_sys::window().and_then(|w| w.navigator().get_gamepads().ok()) else { return Vec::new() };
    list.iter()
        .filter_map(|p| p.dyn_into::<Gamepad>().ok())
        .filter(|p| p.connected() && p.mapping() == GamepadMappingType::Standard)
        .map(|p| (p.index() as usize, p))
        .collect()
}

/// `vibrationActuator.playEffect("dual-rumble", ...)`, which `web-sys` does not have. A browser without it stays still.
fn vibrate(pad: &Gamepad, low: f32, high: f32, ms: f64) {
    let get = |of: &JsValue, name: &str| js_sys::Reflect::get(of, &name.into()).ok().filter(|v| !v.is_undefined() && !v.is_null());
    let Some(actuator) = get(pad, "vibrationActuator") else { return };
    let function = |name| get(&actuator, name).and_then(|f| f.dyn_into::<js_sys::Function>().ok());
    if ms <= 0.0 || (low <= 0.0 && high <= 0.0) {
        if let Some(reset) = function("reset") {
            let _ = reset.call0(&actuator);
        }
        return;
    }
    let Some(play) = function("playEffect") else { return };
    let effect = js_sys::Object::new();
    for (name, value) in [("duration", ms.min(5000.0)), ("strongMagnitude", f64::from(low)), ("weakMagnitude", f64::from(high))] {
        let _ = js_sys::Reflect::set(&effect, &name.into(), &value.into());
    }
    let _ = play.call2(&actuator, &"dual-rumble".into(), &effect);
}

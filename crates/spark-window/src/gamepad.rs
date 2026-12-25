//! Gamepads through gilrs (XInput / DirectInput on Windows, evdev on Linux, IOKit on macOS).

use crate::motion::{SONY, Sensors};
use gilrs::ff::{BaseEffect, BaseEffectType, Effect, EffectBuilder, Replay, Ticks};
use gilrs::{Axis, Button, EventType, Gilrs};
use spark_core::{Input, PadAxis, PadButton};
use std::time::{Duration, Instant};

/// Polls connected gamepads into [`Input`]. Without a usable backend it does nothing.
pub struct Gamepads {
    gilrs: Option<Gilrs>,
    /// Vibrations that still play, with their gamepad: dropping one stops it.
    effects: Vec<(usize, Instant, Effect)>,
    sensors: Option<Sensors>,
}

impl Gamepads {
    pub fn new() -> Self {
        let gilrs = match Gilrs::new() {
            Ok(g) => Some(g),
            Err(gilrs::Error::NotImplemented(g)) => Some(g),
            Err(e) => {
                log::warn!("gamepads disabled: {e}");
                None
            }
        };
        Self { gilrs, effects: Vec::new(), sensors: None }
    }

    /// Registers pads that were connected before the game started.
    pub fn init(&mut self, input: &mut Input) {
        let Some(g) = &self.gilrs else { return };
        for (id, pad) in g.gamepads() {
            log::info!("gamepad connected: {}", pad.name());
            input.pad_connected(usize::from(id), pad.name());
        }
    }

    /// Call once per frame, before the game update.
    pub fn poll(&mut self, input: &mut Input) {
        let Some(g) = &mut self.gilrs else { return };
        let mut changed = false;
        while let Some(ev) = g.next_event() {
            let id = usize::from(ev.id);
            match ev.event {
                EventType::Connected => {
                    let name = g.gamepad(ev.id).name().to_string();
                    log::info!("gamepad connected: {name}");
                    input.pad_connected(id, name);
                    changed = true;
                }
                EventType::Disconnected => {
                    log::info!("gamepad disconnected");
                    input.pad_disconnected(id);
                    changed = true;
                }
                EventType::ButtonPressed(b, _) => button(input, id, b, true),
                EventType::ButtonReleased(b, _) => button(input, id, b, false),
                EventType::ButtonChanged(Button::LeftTrigger2, v, _) => input.pad_axis_event(id, PadAxis::LT, v),
                EventType::ButtonChanged(Button::RightTrigger2, v, _) => input.pad_axis_event(id, PadAxis::RT, v),
                EventType::AxisChanged(a, v, _) => {
                    let axis = match a {
                        Axis::LeftStickX => PadAxis::LeftX,
                        Axis::LeftStickY => PadAxis::LeftY,
                        Axis::RightStickX => PadAxis::RightX,
                        Axis::RightStickY => PadAxis::RightY,
                        Axis::LeftZ => PadAxis::LT,
                        Axis::RightZ => PadAxis::RT,
                        _ => continue,
                    };
                    let v = if matches!(axis, PadAxis::LT | PadAxis::RT) { v.max(0.0) } else { v };
                    input.pad_axis_event(id, axis, v);
                }
                _ => {}
            }
        }
        self.feel(input, changed);
        self.play(input);
    }

    /// Hands over what the motion sensors measured, once the game has asked for them.
    fn feel(&mut self, input: &mut Input, changed: bool) {
        let Some(g) = &self.gilrs else { return };
        if self.sensors.is_none() && input.motion_wanted() {
            self.sensors = Sensors::start();
        }
        let Some(sensors) = &self.sensors else { return };
        if changed {
            sensors.look_again();
        }
        for (product, nth, motion) in sensors.take() {
            let same = g.gamepads().filter(|(_, pad)| pad.vendor_id() == Some(SONY) && pad.product_id() == Some(product));
            // Some backends do not say who made a pad. A single one can only be the one with the sensors.
            let lone = || (g.gamepads().count() == 1).then(|| g.gamepads().next()).flatten();
            if let Some((id, _)) = same.into_iter().nth(nth).or_else(lone) {
                input.pad_motion_event(usize::from(id), motion);
            }
        }
    }

    /// Starts and stops the vibrations the game asked for.
    fn play(&mut self, input: &mut Input) {
        let Some(g) = &mut self.gilrs else { return };
        let (stop, start) = input.take_rumbles();
        let now = Instant::now();
        self.effects.retain(|(pad, end, _)| *end > now && !stop.contains(pad));
        for r in start {
            let Some(id) = g.gamepads().find(|(id, pad)| usize::from(*id) == r.pad && pad.is_ff_supported()).map(|(id, _)| id) else {
                continue;
            };
            let motor = |kind| BaseEffect {
                kind,
                scheduling: Replay { play_for: Ticks::from_ms((r.seconds * 1000.0) as u32), ..Default::default() },
                envelope: Default::default(),
            };
            let level = |v: f32| (v * f32::from(u16::MAX)) as u16;
            let effect = EffectBuilder::new()
                .add_effect(motor(BaseEffectType::Strong { magnitude: level(r.low) }))
                .add_effect(motor(BaseEffectType::Weak { magnitude: level(r.high) }))
                .repeat(gilrs::ff::Repeat::For(Ticks::from_ms((r.seconds * 1000.0) as u32)))
                .gamepads(&[id])
                .finish(g);
            match effect.and_then(|e| e.play().map(|()| e)) {
                Ok(e) => self.effects.push((r.pad, now + Duration::from_secs_f32(r.seconds), e)),
                Err(e) => log::debug!("gamepad vibration: {e}"),
            }
        }
    }
}

impl Default for Gamepads {
    fn default() -> Self {
        Self::new()
    }
}

fn button(input: &mut Input, id: usize, b: Button, down: bool) {
    let pad = match b {
        Button::South => PadButton::A,
        Button::East => PadButton::B,
        Button::West => PadButton::X,
        Button::North => PadButton::Y,
        Button::LeftTrigger => PadButton::LB,
        Button::RightTrigger => PadButton::RB,
        Button::Select => PadButton::Back,
        Button::Start => PadButton::Start,
        Button::LeftThumb => PadButton::LStick,
        Button::RightThumb => PadButton::RStick,
        Button::DPadUp => PadButton::Up,
        Button::DPadDown => PadButton::Down,
        Button::DPadLeft => PadButton::Left,
        Button::DPadRight => PadButton::Right,
        // Triggers come as analog values (ButtonChanged) and become lt / rt buttons there.
        _ => return,
    };
    input.pad_button_event(id, pad, down);
}

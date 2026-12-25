//! Vibration of gamepads: the game asks, the window's gamepad backend plays.

use crate::input::Input;

/// Longest single vibration, seconds.
pub const MAX_RUMBLE: f32 = 10.0;

/// One vibration of one gamepad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rumble {
    /// Backend id of the gamepad.
    pub pad: usize,
    /// Strength of the heavy and of the light motor, 0..1.
    pub low: f32,
    pub high: f32,
    pub seconds: f32,
}

/// What is asked for and what is still going on.
#[derive(Clone, Debug, Default)]
pub struct Motors {
    /// Not taken by the backend yet.
    asked: Vec<Rumble>,
    /// Still running, with the seconds that are left.
    running: Vec<Rumble>,
    /// Gamepads to silence before what was asked is played.
    stop: Vec<usize>,
}

impl Input {
    /// Vibrates gamepad `pad` (a position in [`Input::pads`]) or all of them. Vibrations add up. Returns how many
    /// gamepads were asked.
    pub fn rumble(&mut self, pad: Option<usize>, low: f32, high: f32, seconds: f32) -> usize {
        if !(low.is_finite() && high.is_finite() && seconds.is_finite()) || seconds <= 0.0 || self.suspended() {
            return 0;
        }
        let (low, high) = (low.clamp(0.0, 1.0), high.clamp(0.0, 1.0));
        let ids = self.pad_ids(pad);
        for &pad in &ids {
            let r = Rumble { pad, low, high, seconds: seconds.min(MAX_RUMBLE) };
            self.motors.asked.push(r);
            self.motors.running.push(r);
        }
        ids.len()
    }

    /// Ends the vibration of a gamepad, or of all of them.
    pub fn stop_rumble(&mut self, pad: Option<usize>) {
        let ids = self.pad_ids(pad);
        self.motors.asked.retain(|r| !ids.contains(&r.pad));
        self.motors.running.retain(|r| !ids.contains(&r.pad));
        self.motors.stop.extend(ids);
    }

    /// How strongly the motors of a gamepad (or the strongest of all) turn now: heavy, light.
    pub fn rumbling(&self, pad: Option<usize>) -> (f32, f32) {
        let ids = self.pad_ids(pad);
        ids.iter()
            .map(|id| self.motors.running.iter().filter(|r| r.pad == *id).fold((0.0, 0.0), |(l, h), r| (l + r.low, h + r.high)))
            .fold((0.0f32, 0.0f32), |(l, h), (a, b)| (l.max(a.min(1.0)), h.max(b.min(1.0))))
    }

    /// Gamepads to silence and vibrations to start since the last call. For the gamepad backend.
    pub fn take_rumbles(&mut self) -> (Vec<usize>, Vec<Rumble>) {
        (std::mem::take(&mut self.motors.stop), std::mem::take(&mut self.motors.asked))
    }

    pub(crate) fn advance_motors(&mut self, dt: f32) {
        self.motors.running.retain_mut(|r| {
            r.seconds -= dt;
            r.seconds > 0.0
        });
        if self.motors.asked.len() > 64 {
            // Nobody takes them (a run without a window).
            self.motors.asked.clear();
        }
    }

    fn pad_ids(&self, pad: Option<usize>) -> Vec<usize> {
        match pad {
            Some(i) => self.pads.get(i).map(|p| p.id).into_iter().collect(),
            None => self.pads.iter().map(|p| p.id).collect(),
        }
    }
}

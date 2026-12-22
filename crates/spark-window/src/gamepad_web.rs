//! Gamepads are not wired up in the browser build yet: every method does nothing.

use spark_core::Input;

/// A no-op stand-in for the gilrs-backed [`crate::Gamepads`] on the web target.
#[derive(Default)]
pub struct Gamepads;

impl Gamepads {
    pub fn new() -> Self {
        Self
    }

    pub fn init(&mut self, _input: &mut Input) {}

    pub fn poll(&mut self, input: &mut Input) {
        input.take_rumbles();
    }
}

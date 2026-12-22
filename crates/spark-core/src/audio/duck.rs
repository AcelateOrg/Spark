//! Buses that make room for others: the music goes down while somebody speaks.

use super::{Audio, AudioCommand, BusId};

/// How a bus gives way to another one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ducking {
    /// What is left of its volume, 0..1.
    pub to: f32,
    /// Seconds down, seconds it stays down after the last sound, and seconds up again.
    pub attack: f32,
    pub hold: f32,
    pub release: f32,
}

impl Default for Ducking {
    fn default() -> Self {
        Self { to: 0.35, attack: 0.15, hold: 0.3, release: 0.8 }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Duck {
    pub bus: BusId,
    under: BusId,
    how: Ducking,
    down: bool,
    quiet: f32,
}

impl Audio {
    /// `bus` gives way while `under` can be heard; `None` ends that.
    pub fn duck(&mut self, bus: BusId, under: BusId, how: Option<Ducking>) {
        self.ducks.retain(|d| d.bus != bus || d.under != under);
        if let Some(how) = how.filter(|_| bus != under) {
            self.ducks.push(Duck { bus, under, how, down: false, quiet: f32::INFINITY });
        }
        self.send_bus_volume(bus, 0.2);
    }

    /// Volume of a bus with everything it gives way to.
    pub(super) fn bus_level(&self, bus: BusId) -> f32 {
        let ducked = self.ducks.iter().filter(|d| d.bus == bus && d.down).map(|d| d.how.to).fold(1.0, f32::min);
        self.bus_volume(bus) * ducked
    }

    pub(super) fn send_bus_volume(&mut self, bus: BusId, fade: f32) {
        let volume = self.bus_level(bus);
        self.commands.push(AudioCommand::BusVolume { bus, volume, fade });
    }

    pub(super) fn update_ducks(&mut self, dt: f32) {
        for i in 0..self.ducks.len() {
            let Duck { bus, under, how, down, quiet } = self.ducks[i];
            let quiet = if self.voices.sounds_on(under) { 0.0 } else { quiet + dt };
            let wanted = quiet <= if down { how.hold } else { 0.0 };
            self.ducks[i].quiet = quiet;
            self.ducks[i].down = wanted;
            if wanted != down {
                self.send_bus_volume(bus, if wanted { how.attack } else { how.release });
            }
        }
    }
}

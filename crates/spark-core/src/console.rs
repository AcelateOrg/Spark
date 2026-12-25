//! The console of a running game: lines of text, and commands and settings to type. The host of the scripts knows the
//! commands and draws it; the frame runner opens it and keeps the keys away from the game while it is open.

use std::collections::VecDeque;

use crate::Color;
use crate::input::Key;

/// Lines it remembers.
pub const MAX_LINES: usize = 1000;
/// Longest line, in bytes.
const MAX_LENGTH: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct ConsoleLine {
    pub text: String,
    /// `None`: the usual color.
    pub color: Option<Color>,
}

#[derive(Debug, Clone)]
pub struct Console {
    /// Whether its key opens it.
    pub enabled: bool,
    pub open: bool,
    /// Whether commands that change the game to someone's advantage work.
    pub cheats: bool,
    pub key: Key,
    pub lines: VecDeque<ConsoleLine>,
    /// Lines that are gone from the front: tells a reader how far the numbering went.
    pub dropped: usize,
}

impl Default for Console {
    fn default() -> Self {
        // Players of a finished game get it only when the game says so.
        let making = !crate::vfs::is_packed();
        Self { enabled: making, open: false, cheats: making, key: Key::Backquote, lines: VecDeque::new(), dropped: 0 }
    }
}

impl Console {
    pub fn print(&mut self, text: &str, color: Option<Color>) {
        for line in text.split('\n') {
            let line = line.trim_end_matches('\r');
            let mut end = line.len().min(MAX_LENGTH);
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            self.lines.push_back(ConsoleLine { text: line[..end].to_string(), color });
        }
        while self.lines.len() > MAX_LINES {
            self.lines.pop_front();
            self.dropped += 1;
        }
    }

    pub fn clear(&mut self) {
        self.dropped += self.lines.len();
        self.lines.clear();
    }
}

/// Opens or closes it on its key, and hides the devices from the game while it is open.
pub(crate) fn begin(world: &mut crate::World) {
    let console = &mut world.console;
    if console.enabled && world.input.pressed(console.key) {
        console.open = !console.open;
        // The character of that key is not the first one of a command.
        world.input.text.clear();
    }
    if console.open {
        world.input.hide();
    }
}

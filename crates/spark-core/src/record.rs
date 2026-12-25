//! Recording what the game shows and plays into a video file. The world only keeps the wish and the news; the program
//! around it (`spark::App`) has the pictures and does the work.

use std::path::PathBuf;

/// Pictures per second a recording can have.
pub const FPS: std::ops::RangeInclusive<u32> = 1..=240;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub path: PathBuf,
    pub fps: u32,
    /// Of the pictures, 1..=100.
    pub quality: u8,
    pub sound: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Start(Settings),
    Stop,
}

#[derive(Clone, Debug, Default)]
pub struct Recording {
    pub request: Option<Request>,
    /// The file being written.
    pub active: Option<PathBuf>,
    /// Seconds in it.
    pub seconds: f64,
    /// Why the last one ended before it was asked to.
    pub error: Option<String>,
}

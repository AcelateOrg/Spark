//! What the player says: the microphone, one channel at [`RATE`].

/// Samples per second a [`Microphone`] gives, whatever the device has.
pub const RATE: u32 = 48_000;
/// Seconds kept for a game that does not read them.
const KEEP: usize = 10;

/// Something that hears (see `spark-audio`).
pub trait Microphone: Send {
    fn devices(&self) -> Vec<String>;
    /// Starts to listen; `None` is the device of the system. What goes wrong later is told by [`Microphone::read`].
    fn open(&mut self, device: Option<&str>) -> Result<(), String>;
    fn close(&mut self);
    /// Adds what came in since the last call. An error means that it is closed now.
    fn read(&mut self, out: &mut Vec<f32>) -> Result<(), String>;
}

/// A microphone that hears what a test says.
#[derive(Default)]
pub struct Script {
    open: bool,
    said: std::collections::VecDeque<f32>,
}

impl Script {
    fn read(&mut self, out: &mut Vec<f32>, seconds: f32) {
        let n = (seconds * RATE as f32).round() as usize;
        out.extend((0..n).map(|_| self.said.pop_front().unwrap_or(0.0)));
    }
}

/// The microphone of a world.
#[derive(Default)]
pub struct Hearing {
    device: Option<Box<dyn Microphone>>,
    script: Option<Script>,
    open: bool,
    /// Of the last frame.
    fresh: Vec<f32>,
    kept: Vec<f32>,
    level: f32,
    error: Option<String>,
}

impl std::fmt::Debug for Hearing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hearing").field("open", &self.open).finish()
    }
}

impl Hearing {
    pub fn set_device(&mut self, device: Box<dyn Microphone>) {
        self.device = Some(device);
    }

    pub fn devices(&self) -> Vec<String> {
        self.device.as_ref().map(|d| d.devices()).unwrap_or_default()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, device: Option<&str>) -> Result<(), String> {
        self.close();
        self.error = None;
        match (&mut self.script, &mut self.device) {
            (Some(script), _) => script.open = true,
            (None, Some(d)) => d.open(device)?,
            (None, None) => return Err("there is no microphone here".into()),
        }
        self.open = true;
        Ok(())
    }

    pub fn close(&mut self) {
        if std::mem::take(&mut self.open)
            && let Some(d) = &mut self.device
        {
            d.close();
        }
        if let Some(s) = &mut self.script {
            s.open = false;
        }
        self.fresh.clear();
        self.kept.clear();
        self.level = 0.0;
    }

    /// Why it stopped by itself.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// From now on the microphone hears `samples` and then silence, in game time.
    pub fn say(&mut self, samples: &[f32]) {
        let open = self.open;
        let script = self.script.get_or_insert_with(Script::default);
        script.open = open;
        script.said.extend(samples);
    }

    /// Once a frame.
    pub fn listen(&mut self, dt: f32) {
        self.fresh.clear();
        if !self.open {
            return;
        }
        if let Some(script) = &mut self.script {
            script.read(&mut self.fresh, dt.clamp(0.0, 1.0));
        } else if let Some(Err(e)) = self.device.as_mut().map(|d| d.read(&mut self.fresh)) {
            log::warn!("microphone: {e}");
            self.close();
            self.error = Some(e);
            return;
        }
        if !self.fresh.is_empty() {
            let loud = (self.fresh.iter().map(|s| s * s).sum::<f32>() / self.fresh.len() as f32).sqrt();
            // Up at once, down slowly: something to look at.
            self.level = loud.max(self.level * (-dt * 8.0).exp());
        }
        self.kept.extend_from_slice(&self.fresh);
        let limit = KEEP * RATE as usize;
        if self.kept.len() > limit {
            self.kept.drain(..self.kept.len() - limit);
        }
    }

    /// How loud it is now, 0..1.
    pub fn level(&self) -> f32 {
        self.level
    }

    /// What was heard since the last frame.
    pub fn fresh(&self) -> &[f32] {
        &self.fresh
    }

    /// What was heard since the last call, at most ten seconds.
    pub fn take(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.kept)
    }
}

//! The script debugger of the game inside the editor.
//!
//! A paused script does not return (see `spark_script::debugger`), and the frames of this game normally run on the
//! thread that draws the editor. So while a debugger is attached they run on a thread of their own: the whole session
//! moves there for one frame and comes back. The editor waits for the frame as it always does, but not for a paused
//! script: then it goes on without the session, with the last picture of the game, until the script has run on.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use engine::script::DebugHost;
use engine::{World, run_frame};
use spark_devtools::debug::{DebugCommand, DebugMessage};

use super::{Built, run_guarded};

/// The editor draws again after this time, also when a script is not paused but just takes long.
const PATIENCE: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Shared {
    /// Nobody could continue the script any more.
    closed: AtomicBool,
    paused: AtomicBool,
}

/// The editor's end. Dropping it lets a paused script run on without a debugger.
pub(super) struct Link {
    commands: Sender<(u64, DebugCommand)>,
    messages: Receiver<DebugMessage>,
    shared: Arc<Shared>,
}

/// The game's end.
pub(super) struct Host {
    commands: Receiver<(u64, DebugCommand)>,
    messages: Sender<DebugMessage>,
    shared: Arc<Shared>,
}

pub(super) fn connect() -> (Link, Host) {
    let shared = Arc::new(Shared::default());
    let (commands, received) = channel();
    let (sent, messages) = channel();
    (Link { commands, messages, shared: shared.clone() }, Host { commands: received, messages: sent, shared })
}

impl Link {
    pub fn send(&self, request: u64, command: DebugCommand) {
        let _ = self.commands.send((request, command));
    }

    pub fn messages(&self) -> Vec<DebugMessage> {
        self.messages.try_iter().collect()
    }

    pub fn paused(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
    }
}

impl DebugHost for Host {
    fn receive(&self) -> Option<(u64, DebugCommand)> {
        self.commands.try_recv().ok()
    }

    fn send(&self, message: DebugMessage) {
        let _ = self.messages.send(message);
    }

    fn alive(&self) -> bool {
        !self.shared.closed.load(Ordering::Acquire)
    }

    fn pause(&self, _world: &mut World, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
    }
}

type Done = (Built, Result<(), String>);

/// The thread that runs the frames of one game.
pub(super) struct Worker {
    frames: Sender<(Built, f32)>,
    done: Receiver<Done>,
}

pub(super) enum Frame {
    Done(Done),
    /// Paused, or still busy.
    Held,
    Lost,
}

impl Worker {
    pub fn start() -> std::io::Result<Self> {
        let (frames, todo) = channel::<(Built, f32)>();
        let (sent, done) = channel();
        // Scripts may nest as deep here as on the main thread.
        std::thread::Builder::new().name("spark-viewport-frames".into()).stack_size(8 << 20).spawn(move || {
            while let Ok((mut session, dt)) = todo.recv() {
                let result = run_guarded(|| run_frame(&mut session.0.game, &mut session.0.world, dt));
                if let Err(unwanted) = sent.send((session, result)) {
                    // The editor stopped this game while it was paused.
                    let _ = run_guarded(move || drop(unwanted.0));
                    break;
                }
            }
        })?;
        Ok(Self { frames, done })
    }

    /// Gives the session back when the thread is gone.
    pub fn run(&self, session: Built, dt: f32) -> Result<(), Built> {
        self.frames.send((session, dt)).map_err(|e| e.0.0)
    }

    /// Waits for the frame, but not for a paused script.
    pub fn wait(&self, link: Option<&Link>) -> Frame {
        let start = Instant::now();
        loop {
            match self.done.recv_timeout(Duration::from_millis(1)) {
                Ok(done) => return Frame::Done(done),
                Err(RecvTimeoutError::Disconnected) => return Frame::Lost,
                Err(RecvTimeoutError::Timeout) => {
                    if link.is_some_and(Link::paused) || start.elapsed() > PATIENCE {
                        return Frame::Held;
                    }
                }
            }
        }
    }
}

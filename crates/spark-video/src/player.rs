//! Playback state and the background frame decoder.
//!
//! The frame thread owns the playback clock: `time` advances by the simulation delta, so a replay is reproducible.
//! A worker thread decodes the target frame ahead of the draw; `seek` waits for its exact frame, which is what a
//! deterministic test needs. A clip that runs slower than its decoder keeps the last ready frame instead of
//! blocking the frame.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::{Decoder, Frame, Info, VideoError};

/// How long `seek` may wait for the exact frame before it gives up. A 4K frame of this format decodes in a few
/// milliseconds; five seconds means something is wrong (a dead worker), not a slow disk.
const SEEK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum Request {
    Frame { index: u32, generation: u64 },
    Stop,
}

enum Reply {
    Frame { generation: u64, index: u32, frame: Frame },
    Error { generation: u64, message: String },
}

struct Worker {
    // Keep the embedded soundtrack available to restart after the audio handle expires.
    // This shares the file with the worker rather than retaining a second WAV buffer.
    decoder: Arc<Decoder>,
    requests: Option<Sender<Request>>,
    replies: Receiver<Reply>,
    thread: Option<JoinHandle<()>>,
    /// Without a thread (a browser), the ends the thread would hold: frames are decoded when they are asked for.
    inline: Option<(Receiver<Request>, Sender<Reply>)>,
}

impl Worker {
    fn start(decoder: Decoder) -> Result<Self, VideoError> {
        let (requests, asked) = mpsc::channel();
        let (answer, replies) = mpsc::channel();
        let decoder = Arc::new(decoder);
        if cfg!(target_arch = "wasm32") {
            return Ok(Self { decoder, requests: Some(requests), replies, thread: None, inline: Some((asked, answer)) });
        }
        let own = Arc::clone(&decoder);
        let thread = thread::Builder::new()
            .name("spark-video".into())
            .spawn(move || worker_loop(&own, asked, answer))
            .map_err(|e| VideoError::new(format!("cannot start the video decoder: {e}")))?;
        Ok(Self { decoder, requests: Some(requests), replies, thread: Some(thread), inline: None })
    }

    /// Hands over a request; without a thread it is answered before this returns.
    fn ask(&self, index: u32, generation: u64) -> Result<(), VideoError> {
        let requests = self.requests.as_ref().ok_or_else(|| VideoError::new("the video decoder is not running"))?;
        requests.send(Request::Frame { index, generation }).map_err(|_| VideoError::new("the video decoder stopped"))?;
        if let Some((asked, answer)) = &self.inline {
            while let Ok(Request::Frame { index, generation }) = asked.try_recv() {
                let _ = answer.send(decode(&self.decoder, index, generation));
            }
        }
        Ok(())
    }

    /// The next reply; waits for the thread until `limit`.
    fn wait(&self, limit: &mut Option<Instant>) -> Result<Reply, RecvTimeoutError> {
        match self.replies.try_recv() {
            Ok(reply) => return Ok(reply),
            Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
            // Nobody else will answer, and a browser cannot wait.
            Err(TryRecvError::Empty) if self.inline.is_some() => return Err(RecvTimeoutError::Timeout),
            Err(TryRecvError::Empty) => {}
        }
        let end = *limit.get_or_insert_with(|| Instant::now() + SEEK_TIMEOUT);
        self.replies.recv_timeout(end.saturating_duration_since(Instant::now()))
    }
}

fn decode(decoder: &Decoder, index: u32, generation: u64) -> Reply {
    match decoder.frame(index) {
        Ok(frame) => Reply::Frame { generation, index, frame },
        Err(e) => Reply::Error { generation, message: e.to_string() },
    }
}

impl std::fmt::Debug for Worker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker").field("alive", &(self.thread.is_some() || self.inline.is_some())).finish()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(tx) = self.requests.take() {
            let _ = tx.send(Request::Stop);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn worker_loop(decoder: &Decoder, requests: Receiver<Request>, replies: Sender<Reply>) {
    'worker: while let Ok(r @ Request::Frame { .. }) = requests.recv() {
        let mut request = r;
        // The frame thread may have queued several targets while the worker was idle. Only the newest matters:
        // video skips frames rather than playing them late.
        loop {
            match requests.try_recv() {
                Ok(r @ Request::Frame { .. }) => request = r,
                Ok(Request::Stop) => break 'worker,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break 'worker,
            }
        }
        let Request::Frame { index, generation } = request else { break };
        if replies.send(decode(decoder, index, generation)).is_err() {
            break;
        }
    }
}

/// Playback of one clip: clock, state and the decoder worker.
#[derive(Debug)]
pub struct Player {
    info: Info,
    worker: Option<Worker>,
    time: f32,
    playing: bool,
    looping: bool,
    ended: bool,
    /// The frame the texture currently shows.
    frame: u32,
    /// The last frame the worker produced and that the texture does not show yet.
    pending: Option<Frame>,
    /// The generation of the latest request, and of the latest reply applied.
    generation: u64,
    accepted: u64,
    /// The index of the frame the latest request asked for.
    requested: Option<u32>,
    error: Option<String>,
}

impl Player {
    /// Starts the decoder worker for `decoder`. The worker decodes frames on demand.
    pub fn new(decoder: Decoder) -> Result<Self, VideoError> {
        let info = decoder.info();
        Ok(Self {
            info,
            worker: Some(Worker::start(decoder)?),
            time: 0.0,
            playing: false,
            looping: false,
            ended: false,
            frame: 0,
            pending: None,
            generation: 0,
            accepted: 0,
            requested: None,
            error: None,
        })
    }

    pub fn info(&self) -> Info {
        self.info
    }

    /// The clip's original soundtrack, shared with the decoder even after playback ends.
    pub fn audio_wav(&self) -> Option<&[u8]> {
        self.worker.as_ref()?.decoder.audio_wav()
    }

    /// Playback position in seconds. It is simulation time, not wall-clock time.
    pub fn time(&self) -> f32 {
        self.time
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    pub fn looping(&self) -> bool {
        self.looping
    }

    /// True once a non-looping clip reached its last frame.
    pub fn ended(&self) -> bool {
        self.ended
    }

    /// The frame whose pixels were last handed to the texture.
    pub fn frame(&self) -> u32 {
        self.frame
    }

    /// A decode failure, if the worker could not read a frame.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_looping(&mut self, on: bool) {
        self.looping = on;
    }

    /// Starts (or resumes) playback. A clip that reached its end starts from the first frame.
    pub fn play(&mut self) -> Result<(), VideoError> {
        if self.ended || self.time >= self.info.duration {
            self.seek(0.0)?;
        } else if self.error.is_some() {
            self.seek(self.time)?;
        }
        self.ended = false;
        self.playing = true;
        Ok(())
    }

    pub fn pause(&mut self) {
        self.playing = false;
    }

    /// Stops and rewinds to the first frame.
    pub fn stop(&mut self) {
        self.playing = false;
        self.ended = false;
        if let Err(e) = self.seek(0.0) {
            self.error = Some(e.to_string());
        }
    }

    /// Jumps to `seconds` and waits until that exact frame is ready. Safe to call every frame; it blocks only when
    /// the target frame is not decoded yet.
    pub fn seek(&mut self, seconds: f32) -> Result<(), VideoError> {
        let seconds = clamp_time(seconds, self.info.duration);
        let index = self.frame_at(seconds);
        if self.frame == index {
            self.keep_current_frame();
            // A previous failure belongs to the old target. A dead worker is still
            // reported below, but an intact displayed frame is safe to rewind to.
            self.error = None;
            self.drain();
            if let Some(error) = &self.error {
                return Err(VideoError::new(error.clone()));
            }
        } else if let Err(error) = self.decode_exact(index) {
            self.keep_current_frame();
            self.playing = false;
            self.error = Some(error.to_string());
            return Err(error);
        }
        self.error = None;
        self.time = seconds;
        self.ended = !self.looping && seconds >= self.info.duration && self.info.duration > 0.0;
        if self.ended {
            self.playing = false;
        }
        Ok(())
    }

    /// Staying on the displayed frame is a seek too: invalidate both queued and late replies
    /// without dropping an already decoded frame still waiting for its texture upload.
    fn keep_current_frame(&mut self) {
        if self.requested.take().is_some() {
            self.generation += 1;
            self.accepted = self.generation;
        }
    }

    fn decode_exact(&mut self, index: u32) -> Result<(), VideoError> {
        let generation = self.request(index)?;
        let mut limit = None;
        loop {
            let Some(worker) = &self.worker else {
                return Err(VideoError::new("the video decoder is not running"));
            };
            let reply = match worker.wait(&mut limit) {
                Ok(reply) => reply,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(VideoError::new(format!("timed out waiting for video frame {index}")));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(VideoError::new("the video decoder stopped"));
                }
            };
            match reply {
                Reply::Frame { generation: g, index: i, frame } if g == generation && i == index => {
                    self.accepted = g;
                    self.frame = i;
                    self.pending = Some(frame);
                    self.requested = None;
                    return Ok(());
                }
                Reply::Error { generation: g, message } if g == generation => {
                    return Err(VideoError::new(message));
                }
                // A reply for an older request (or a frame the worker coalesced away): keep waiting for the
                // one this seek asked for.
                _ => continue,
            }
        }
    }

    /// Advances the clock by `dt` seconds and asks the worker for the frame to show next.
    pub fn update(&mut self, dt: f32) {
        self.drain();
        if !self.playing || !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.time += dt;
        let duration = self.info.duration;
        if duration > 0.0 && self.time >= duration {
            if self.looping {
                self.time = self.time.rem_euclid(duration);
            } else {
                self.time = duration;
                self.playing = false;
                self.ended = true;
            }
        }
        let index = self.frame_at(self.time);
        if index == self.frame {
            self.keep_current_frame();
        } else if let Err(e) = self.request(index) {
            self.error = Some(e.to_string());
            self.playing = false;
        }
        self.drain();
    }

    /// The frame the texture should show now, once.
    pub fn take_frame(&mut self) -> Option<Frame> {
        self.pending.take()
    }

    fn frame_at(&self, seconds: f32) -> u32 {
        crate::frame_index(self.info.fps, self.info.frame_count, seconds)
    }

    /// Asks the worker for `index`; returns the generation of the request.
    fn request(&mut self, index: u32) -> Result<u64, VideoError> {
        if self.requested == Some(index) {
            return Ok(self.generation);
        }
        self.generation += 1;
        let generation = self.generation;
        let Some(worker) = &self.worker else {
            return Err(VideoError::new("the video decoder is not running"));
        };
        worker.ask(index, generation)?;
        self.requested = Some(index);
        Ok(generation)
    }

    fn drain(&mut self) {
        let Some(worker) = &self.worker else { return };
        loop {
            match worker.replies.try_recv() {
                Ok(Reply::Frame { generation, index, frame }) => {
                    if generation < self.accepted {
                        continue;
                    }
                    self.accepted = generation;
                    if generation == self.generation {
                        self.requested = None;
                    }
                    if index != self.frame {
                        self.frame = index;
                        self.pending = Some(frame);
                    }
                }
                Ok(Reply::Error { generation, message }) => {
                    if generation < self.generation {
                        continue;
                    }
                    self.accepted = generation;
                    self.requested = None;
                    self.error = Some(message);
                    self.playing = false;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.error.get_or_insert_with(|| "the video decoder stopped".into());
                    self.playing = false;
                    return;
                }
            }
        }
    }
}

fn clamp_time(seconds: f32, duration: f32) -> f32 {
    if seconds.is_nan() || seconds.is_sign_negative() {
        0.0
    } else if seconds > duration || seconds.is_infinite() {
        duration
    } else {
        seconds
    }
}

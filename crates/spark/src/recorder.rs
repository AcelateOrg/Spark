//! Writes the pictures and the sound of a run into an AVI file (`recording.start`, `--record`).
//!
//! A thread of its own packs the pictures. A game in a window never waits for it: when it falls behind, the video
//! repeats a picture. A run without a window waits and records every frame, however long one takes.

use std::collections::VecDeque;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::Instant;

use spark_core::ImageData;
use spark_core::record::Settings;
use spark_video::avi::{AviWriter, MAX_BYTES, Sound};

const SOUND: Sound = Sound { rate: 48_000, channels: 2 };
/// Pictures that may wait for the thread; it packs that many side by side.
const WAITING: usize = 8;

struct Picture {
    index: u64,
    image: ImageData,
    sound: Option<spark_audio::tap::Heard>,
}

pub(crate) struct Recorder {
    path: PathBuf,
    fps: u32,
    sound: bool,
    started: Instant,
    /// Number of the next picture.
    next: u64,
    /// Every frame is a picture, whatever the clock says.
    every: bool,
    send: Option<SyncSender<Picture>>,
    thread: Option<JoinHandle<Result<(), String>>>,
}

impl Recorder {
    pub(crate) fn start(settings: &Settings, every: bool) -> Result<Self, String> {
        let path = settings.path.clone();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        // Find out now, not in a thread, that nothing can be written there.
        File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (send, receive) = sync_channel(WAITING);
        let writer = Writer {
            path: path.clone(),
            part: 1,
            fps: settings.fps,
            quality: settings.quality,
            sound: settings.sound,
            file: None,
            size: (0, 0),
            next: 0,
            heard: VecDeque::new(),
            fraction: 0.0,
            written: 0,
        };
        let thread =
            std::thread::Builder::new().name("spark recording".into()).spawn(move || writer.run(receive)).map_err(|e| e.to_string())?;
        if settings.sound {
            spark_audio::tap::listen(true);
        }
        log::info!("recording to {}", path.display());
        Ok(Self {
            path,
            fps: settings.fps,
            sound: settings.sound,
            started: Instant::now(),
            next: 0,
            every,
            send: Some(send),
            thread: Some(thread),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn seconds(&self) -> f64 {
        self.next as f64 / self.fps as f64
    }

    /// The number of the picture this frame has to be, if it is one.
    pub(crate) fn wants(&mut self) -> Option<u64> {
        let now = if self.every { self.next } else { (self.started.elapsed().as_secs_f64() * self.fps as f64) as u64 };
        if now < self.next {
            return None;
        }
        self.next = now + 1;
        Some(now)
    }

    /// An error means the recording is over.
    pub(crate) fn add(&mut self, index: u64, image: ImageData) -> Result<(), String> {
        let sound = self.sound.then(spark_audio::tap::take);
        let Some(send) = &self.send else { return Ok(()) };
        let picture = Picture { index, image, sound };
        let sent = if self.every {
            send.send(picture).is_ok()
        } else {
            match send.try_send(picture) {
                Ok(()) => true,
                Err(TrySendError::Disconnected(_)) => false,
                Err(TrySendError::Full(p)) => {
                    // The picture can be missing, its sound cannot: it goes back in front of what comes next.
                    if let Some(sound) = p.sound {
                        spark_audio::tap::put_back(sound);
                    }
                    true
                }
            }
        };
        if sent { Ok(()) } else { Err(self.finish().err().unwrap_or_else(|| "the recording stopped".into())) }
    }

    /// Writes what is left and closes the file.
    pub(crate) fn finish(&mut self) -> Result<(), String> {
        if self.sound {
            spark_audio::tap::listen(false);
        }
        self.send = None;
        match self.thread.take().map(JoinHandle::join) {
            None => Ok(()),
            Some(Ok(result)) => {
                if result.is_ok() {
                    log::info!("recording saved: {} ({:.1} s)", self.path.display(), self.seconds());
                }
                result
            }
            Some(Err(_)) => Err("the recording thread stopped".into()),
        }
    }
}

struct Writer {
    path: PathBuf,
    part: u32,
    fps: u32,
    quality: u8,
    sound: bool,
    file: Option<AviWriter<BufWriter<File>>>,
    size: (u32, u32),
    /// Number of the next picture in the whole recording.
    next: u64,
    /// Sound at the rate of the file that is not in it yet.
    heard: VecDeque<[i16; 2]>,
    /// Where the next sample stands between two that were heard.
    fraction: f64,
    /// Samples in all files so far.
    written: u64,
}

impl Writer {
    fn run(mut self, receive: Receiver<Picture>) -> Result<(), String> {
        let result = self.work(&receive);
        let closed = self.close();
        let result = result.and(closed).map_err(|e| format!("{}: {e}", self.path.display()));
        if let Err(e) = &result {
            log::error!("recording: {e}");
        }
        result
    }

    fn work(&mut self, receive: &Receiver<Picture>) -> std::io::Result<()> {
        while let Ok(first) = receive.recv() {
            let mut batch = vec![first];
            batch.extend(receive.try_iter().take(WAITING - 1));
            let quality = self.quality;
            let packed = spark_core::tasks::map(&batch, 1, |p| pack(&p.image, quality));
            for (picture, jpeg) in batch.into_iter().zip(packed) {
                if let Some(sound) = &picture.sound {
                    self.hear(sound);
                }
                let (size, jpeg) = jpeg?;
                if self.file.is_none() || self.size != size || self.file.as_ref().is_some_and(|f| f.bytes() > MAX_BYTES) {
                    self.open(size)?;
                }
                let late = picture.index.saturating_sub(self.next);
                let Some(file) = &mut self.file else { continue };
                for _ in 0..late {
                    file.frame(&[])?;
                }
                file.frame(&jpeg)?;
                self.next = picture.index + 1;
                self.write_sound()?;
            }
        }
        Ok(())
    }

    /// Resamples to the rate of the file.
    fn hear(&mut self, sound: &spark_audio::tap::Heard) {
        let step = sound.rate as f64 / SOUND.rate as f64;
        let n = sound.samples.len();
        while (self.fraction as usize) < n {
            let i = self.fraction as usize;
            let (a, b) = (sound.samples[i], sound.samples[(i + 1).min(n - 1)]);
            let t = self.fraction.fract() as f32;
            self.heard.push_back([0, 1].map(|c| ((a[c] + (b[c] - a[c]) * t).clamp(-1.0, 1.0) * 32767.0) as i16));
            self.fraction += step;
        }
        self.fraction -= n as f64;
    }

    /// Sound up to the end of the newest picture. A device that was away leaves silence, one that runs fast is cut.
    fn write_sound(&mut self) -> std::io::Result<()> {
        if !self.sound {
            return Ok(());
        }
        let quarter = SOUND.rate as u64 / 4;
        let due = (self.next * SOUND.rate as u64 / self.fps as u64).saturating_sub(self.written);
        let there = self.heard.len() as u64;
        let mut samples: Vec<i16> = Vec::new();
        if there + quarter < due {
            samples.resize((due - there - quarter / 2) as usize * 2, 0);
        } else if there > due + 2 * quarter {
            self.heard.drain(..(there - due - quarter) as usize);
        }
        let take = (due - samples.len() as u64 / 2).min(self.heard.len() as u64) as usize;
        samples.extend(self.heard.drain(..take).flatten());
        self.written += samples.len() as u64 / 2;
        match &mut self.file {
            Some(file) => file.sound(&samples),
            None => Ok(()),
        }
    }

    /// The first file, or the next part after it grew too large or the window changed its size.
    fn open(&mut self, size: (u32, u32)) -> std::io::Result<()> {
        if self.file.is_some() {
            self.close()?;
            self.part += 1;
        }
        let path = if self.part == 1 {
            self.path.clone()
        } else {
            let stem = self.path.file_stem().unwrap_or_default().to_string_lossy();
            self.path.with_file_name(format!("{stem}-{}.avi", self.part))
        };
        let file = BufWriter::with_capacity(1 << 20, File::create(&path)?);
        self.file = Some(AviWriter::new(file, size.0, size.1, self.fps, self.sound.then_some(SOUND))?);
        self.size = size;
        Ok(())
    }

    fn close(&mut self) -> std::io::Result<()> {
        match self.file.take() {
            Some(file) => file.finish().map(drop),
            None => Ok(()),
        }
    }
}

/// A picture as JPEG, with even sides: some programs refuse others.
fn pack(image: &ImageData, quality: u8) -> std::io::Result<((u32, u32), Vec<u8>)> {
    let (w, h) = ((image.width & !1).max(1), (image.height & !1).max(1));
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for row in image.pixels.chunks_exact(image.width as usize * 4).take(h as usize) {
        for p in row[..w as usize * 4].as_chunks::<4>().0 {
            rgb.extend_from_slice(&p[..3]);
        }
    }
    let mut out = Vec::with_capacity(rgb.len() / 8);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
        .map_err(std::io::Error::other)?;
    Ok(((w, h), out))
}

//! The microphone of the machine, through cpal. The stream lives on a thread of its own: some systems do not let it move.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::time::Duration;

use kira::backend::cpal::cpal;
use spark_core::audio::microphone::{Microphone, RATE};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};

/// Pieces of sound that may wait for the game; more are thrown away (it is loading, or paused in a debugger).
const WAITING: usize = 256;

#[derive(Default)]
pub struct Capture(Option<Open>);

struct Open {
    heard: Receiver<Result<Vec<f32>, String>>,
    /// Dropped: the thread ends and the stream with it.
    _stop: Sender<()>,
}

fn name_of(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_string())
}

fn devices() -> Vec<String> {
    cpal::default_host().input_devices().map(|list| list.filter_map(|d| name_of(&d)).collect()).unwrap_or_default()
}

impl Microphone for Capture {
    fn devices(&self) -> Vec<String> {
        devices()
    }

    fn open(&mut self, device: Option<&str>) -> Result<(), String> {
        self.close();
        let device = device.map(str::to_string);
        if let Some(name) = &device
            && !devices().contains(name)
        {
            return Err(format!("no microphone '{name}' (there are: {})", devices().join(", ")));
        }
        let (send, heard) = sync_channel(WAITING);
        let (stop, quit) = channel::<()>();
        std::thread::Builder::new()
            .name("spark-microphone".into())
            .spawn(move || {
                // Opening can take a moment, and a system may ask the player first: not on the thread of the game.
                match start(device.as_deref(), send.clone()) {
                    Ok(_stream) => while let Err(RecvTimeoutError::Timeout) = quit.recv_timeout(Duration::from_secs(3600)) {},
                    Err(e) => {
                        let _ = send.send(Err(e));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        self.0 = Some(Open { heard, _stop: stop });
        Ok(())
    }

    fn close(&mut self) {
        self.0 = None;
    }

    fn read(&mut self, out: &mut Vec<f32>) -> Result<(), String> {
        let Some(open) = &self.0 else { return Ok(()) };
        while let Ok(piece) = open.heard.try_recv() {
            match piece {
                Ok(samples) => out.extend(samples),
                Err(e) => {
                    self.0 = None;
                    return Err(e);
                }
            }
        }
        Ok(())
    }
}

fn start(name: Option<&str>, send: SyncSender<Result<Vec<f32>, String>>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let device = match name {
        None => host.default_input_device(),
        Some(name) => host.input_devices().map_err(|e| e.to_string())?.find(|d| name_of(d).as_deref() == Some(name)),
    };
    let device = device.ok_or("there is no microphone")?;
    let config = device.default_input_config().map_err(|e| e.to_string())?;
    let stream = match config.sample_format() {
        SampleFormat::F32 => listen::<f32>(&device, config.config(), send),
        SampleFormat::I16 => listen::<i16>(&device, config.config(), send),
        SampleFormat::U16 => listen::<u16>(&device, config.config(), send),
        SampleFormat::I32 => listen::<i32>(&device, config.config(), send),
        SampleFormat::U8 => listen::<u8>(&device, config.config(), send),
        other => return Err(format!("the microphone gives {other}, which is not supported")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn listen<T>(device: &cpal::Device, config: cpal::StreamConfig, send: SyncSender<Result<Vec<f32>, String>>) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let mut resample = Resample::new(config.sample_rate);
    let errors = send.clone();
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let mono = data.chunks_exact(channels).map(|f| f.iter().map(|s| f32::from_sample(*s)).sum::<f32>() / channels as f32);
                let mut out = Vec::with_capacity(data.len() / channels * 2);
                resample.push(mono, &mut out);
                if let Err(TrySendError::Full(_)) = send.try_send(Ok(out)) {
                    // Nobody reads: what comes now is lost.
                }
            },
            move |e: cpal::Error| {
                use cpal::ErrorKind::{DeviceChanged, Xrun};
                if !matches!(e.kind(), Xrun | DeviceChanged) {
                    let _ = errors.try_send(Err(e.to_string()));
                }
            },
            None,
        )
        .map_err(|e| e.to_string())
}

/// To [`RATE`], in a straight line between samples; from a higher rate the average of what falls together.
struct Resample {
    step: f64,
    at: f64,
    last: f32,
    sum: f32,
    count: u32,
}

impl Resample {
    fn new(rate: u32) -> Self {
        Self { step: f64::from(rate) / f64::from(RATE), at: 0.0, last: 0.0, sum: 0.0, count: 0 }
    }

    fn push(&mut self, input: impl Iterator<Item = f32>, out: &mut Vec<f32>) {
        for x in input {
            if self.step > 1.0 {
                (self.sum, self.count) = (self.sum + x, self.count + 1);
                self.at += 1.0;
                if self.at >= self.step {
                    self.at -= self.step;
                    out.push(self.sum / self.count as f32);
                    (self.sum, self.count) = (0.0, 0);
                }
            } else {
                while self.at < 1.0 {
                    out.push(self.last + (x - self.last) * self.at as f32);
                    self.at += self.step;
                }
                self.at -= 1.0;
                self.last = x;
            }
        }
    }
}

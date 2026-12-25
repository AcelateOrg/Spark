//! The microphone in a browser. The browser asks the player first, so it opens some time after the game asked for it.

use std::cell::RefCell;

use spark_core::audio::microphone::Microphone;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AudioContext, AudioProcessingEvent, MediaDeviceInfo, MediaDeviceKind, MediaDevices, MediaStream, MediaStreamAudioSourceNode,
    MediaStreamConstraints, MediaStreamTrack, ScriptProcessorNode,
};

use crate::resample::Resample;

/// Samples in one piece: a power of two, about 40 ms.
const PIECE: u32 = 2048;
/// Samples that may wait for the game (5 s); more are thrown away: the page is in the background.
const WAITING: usize = 5 * spark_core::audio::microphone::RATE as usize;

#[derive(Default)]
pub struct Capture;

/// The page has one microphone. An object of JavaScript must stay on its thread, so they are here and not in [`Capture`].
#[derive(Default)]
struct Page {
    /// Changes with every `open` and `close`: a permission that comes late belongs to nobody.
    turn: u32,
    line: Option<Line>,
    heard: Vec<f32>,
    error: Option<String>,
    devices: Vec<Device>,
    asked: bool,
}

struct Device {
    id: String,
    name: String,
}

struct Line {
    context: AudioContext,
    stream: MediaStream,
    _source: MediaStreamAudioSourceNode,
    ear: ScriptProcessorNode,
    _hear: Closure<dyn FnMut(AudioProcessingEvent)>,
}

impl Drop for Line {
    fn drop(&mut self) {
        self.ear.set_onaudioprocess(None);
        // The sign of the browser that the page listens goes out.
        for track in self.stream.get_tracks() {
            track.unchecked_into::<MediaStreamTrack>().stop();
        }
        let _ = self.context.close();
    }
}

thread_local! {
    static PAGE: RefCell<Page> = RefCell::default();
}

fn text(e: &JsValue) -> String {
    let Some(e) = e.dyn_ref::<js_sys::Error>() else { return format!("{e:?}") };
    match String::from(e.name()).as_str() {
        "NotAllowedError" => "the player does not allow the microphone".into(),
        "NotFoundError" => "there is no microphone".into(),
        _ => e.message().into(),
    }
}

fn media() -> Result<MediaDevices, String> {
    let none = "the browser gives a microphone only to a page from https";
    web_sys::window().and_then(|w| w.navigator().media_devices().ok()).filter(|m| !m.is_undefined()).ok_or_else(|| none.into())
}

/// The browser tells the names only after the player allowed a microphone.
async fn look() {
    let Ok(list) = media().and_then(|m| m.enumerate_devices().map_err(|e| text(&e))) else { return };
    let Ok(list) = JsFuture::from(list).await else { return };
    let devices = js_sys::Array::from(&list)
        .iter()
        .filter_map(|d| d.dyn_into::<MediaDeviceInfo>().ok())
        .filter(|d| d.kind() == MediaDeviceKind::Audioinput && !d.label().is_empty())
        .map(|d| Device { id: d.device_id(), name: d.label() })
        .collect();
    PAGE.with_borrow_mut(|p| p.devices = devices);
}

async fn listen(id: Option<String>) -> Result<Line, String> {
    let audio = js_sys::Object::new();
    if let Some(id) = id {
        let exact = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&exact, &"exact".into(), &id.into());
        let _ = js_sys::Reflect::set(&audio, &"deviceId".into(), &exact);
    }
    let wish = MediaStreamConstraints::new();
    wish.set_audio(&audio);
    let stream = media()?.get_user_media_with_constraints(&wish).map_err(|e| text(&e))?;
    let stream: MediaStream = JsFuture::from(stream).await.map_err(|e| text(&e))?.unchecked_into();
    let context = AudioContext::new().map_err(|e| text(&e))?;
    let source = context.create_media_stream_source(&stream).map_err(|e| text(&e))?;
    let ear = context
        .create_script_processor_with_buffer_size_and_number_of_input_channels_and_number_of_output_channels(PIECE, 1, 1)
        .map_err(|e| text(&e))?;
    let mut resample = Resample::new(context.sample_rate() as u32);
    let hear = Closure::<dyn FnMut(AudioProcessingEvent)>::new(move |event: AudioProcessingEvent| {
        let Ok(piece) = event.input_buffer().and_then(|b| b.get_channel_data(0)) else { return };
        PAGE.with_borrow_mut(|p| {
            if p.heard.len() < WAITING {
                resample.push(piece.into_iter(), &mut p.heard);
            }
        });
    });
    ear.set_onaudioprocess(Some(hear.as_ref().unchecked_ref()));
    // It works only when it leads somewhere; it plays silence.
    source.connect_with_audio_node(&ear).map_err(|e| text(&e))?;
    ear.connect_with_audio_node(&context.destination()).map_err(|e| text(&e))?;
    let _ = context.resume();
    Ok(Line { context, stream, _source: source, ear, _hear: hear })
}

impl Microphone for Capture {
    /// Empty at first: the browser answers later, and only when the player allowed a microphone.
    fn devices(&self) -> Vec<String> {
        if !PAGE.with_borrow_mut(|p| std::mem::replace(&mut p.asked, true)) {
            wasm_bindgen_futures::spawn_local(look());
        }
        PAGE.with_borrow(|p| p.devices.iter().map(|d| d.name.clone()).collect())
    }

    fn open(&mut self, device: Option<&str>) -> Result<(), String> {
        self.close();
        let id = match device {
            None => None,
            Some(name) => {
                let id = PAGE.with_borrow(|p| p.devices.iter().find(|d| d.name == name).map(|d| d.id.clone()));
                Some(id.ok_or_else(|| format!("no microphone '{name}' (there are: {})", self.devices().join(", ")))?)
            }
        };
        let turn = PAGE.with_borrow(|p| p.turn);
        wasm_bindgen_futures::spawn_local(async move {
            let line = listen(id).await;
            PAGE.with_borrow_mut(|p| {
                if p.turn != turn {
                    return;
                }
                match line {
                    Ok(line) => p.line = Some(line),
                    Err(e) => p.error = Some(e),
                }
            });
            look().await;
        });
        Ok(())
    }

    fn close(&mut self) {
        let line = PAGE.with_borrow_mut(|p| {
            p.turn = p.turn.wrapping_add(1);
            p.error = None;
            p.heard.clear();
            p.line.take()
        });
        drop(line);
    }

    fn read(&mut self, out: &mut Vec<f32>) -> Result<(), String> {
        PAGE.with_borrow_mut(|p| {
            out.append(&mut p.heard);
            p.error.take().map_or(Ok(()), Err)
        })
    }
}

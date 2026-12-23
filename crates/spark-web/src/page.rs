//! What the runner asks of the page: messages, the clipboard, links, and the state only the browser knows.

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use web_sys::{ClipboardEvent, Document, KeyboardEvent};

pub fn document() -> Option<Document> {
    web_sys::window().and_then(|w| w.document())
}

/// Shows a message over the game that stays: the reason it stopped.
pub fn message(text: &str, error: bool) {
    let Some(document) = document() else { return };
    if let Some(body) = document.body() {
        let _ = body.class_list().remove_1("running");
        let _ = if error { body.class_list().add_1("failed") } else { body.class_list().remove_1("failed") };
    }
    if let Some(status) = document.get_element_by_id("spark-status") {
        status.set_text_content(Some(text));
    }
}

pub fn set_title(title: &str) {
    if let Some(document) = document() {
        document.set_title(title);
    }
}

/// The mouse belongs to the game. Escape takes it away without asking the game.
pub fn mouse_captured() -> bool {
    document().is_some_and(|d| d.pointer_lock_element().is_some())
}

pub fn fullscreen() -> bool {
    document().is_some_and(|d| d.fullscreen_element().is_some())
}

/// Opens a link in a new tab.
pub fn open_url(url: &str) {
    if let Some(window) = web_sys::window()
        && window.open_with_url_and_target_and_features(url, "_blank", "noopener").is_err()
    {
        log::warn!("the browser did not open {url}");
    }
}

pub fn copy(text: &str) {
    if let Some(window) = web_sys::window() {
        // Only refused when the player did nothing before it; the text stays in the game's own clipboard.
        let write = window.navigator().clipboard().write_text(text);
        wasm_bindgen_futures::spawn_local(async move {
            if wasm_bindgen_futures::JsFuture::from(write).await.is_err() {
                log::debug!("the browser refused the copied text");
            }
        });
    }
}

/// Text the player pasted. A page is told the text only in a `paste` event, which the browser sends when nobody handled
/// Ctrl+V; so these keys do not reach the game's window, and the runner presses V when the text is here.
#[derive(Default)]
pub struct Pastes(Rc<RefCell<Vec<String>>>);

impl Pastes {
    pub fn listen() -> Self {
        let pastes = Self::default();
        let Some(window) = web_sys::window() else { return pastes };
        let keys = Closure::<dyn FnMut(KeyboardEvent)>::new(|event: KeyboardEvent| {
            if event.code() == "KeyV" && (event.ctrl_key() || event.meta_key()) {
                event.stop_propagation();
            }
        });
        let heard = pastes.0.clone();
        let paste = Closure::<dyn FnMut(ClipboardEvent)>::new(move |event: ClipboardEvent| {
            let text = event.clipboard_data().and_then(|data| data.get_data("text").ok()).unwrap_or_default();
            if text.len() <= 1024 * 1024 {
                heard.borrow_mut().push(text);
            }
            event.prevent_default();
        });
        // Capture: before the canvas sees the key.
        let _ = window.add_event_listener_with_callback_and_bool("keydown", keys.as_ref().unchecked_ref(), true);
        let _ = window.add_event_listener_with_callback("paste", paste.as_ref().unchecked_ref());
        // They live as long as the page.
        keys.forget();
        paste.forget();
        pastes
    }

    pub fn take(&self) -> Option<String> {
        self.0.borrow_mut().pop()
    }
}

struct ConsoleLogger;

impl log::Log for ConsoleLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = JsValue::from_str(&format!("[{}] {}", record.level(), record.args()));
        match record.level() {
            log::Level::Error => web_sys::console::error_1(&line),
            log::Level::Warn => web_sys::console::warn_1(&line),
            _ => web_sys::console::log_1(&line),
        }
    }

    fn flush(&self) {}
}

pub fn install_logger() {
    static LOGGER: ConsoleLogger = ConsoleLogger;
    if log::set_logger(&LOGGER).is_err() {
        return;
    }
    log::set_max_level(log::LevelFilter::Info);
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&JsValue::from_str(&format!("spark panicked: {info}")));
        message("The game has crashed. Reload the page to start again; the browser's console says why.", true);
    }));
}

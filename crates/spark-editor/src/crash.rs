//! A mistake in the editor itself: what is unsaved is kept, the report is written, and the person is told, instead of
//! a window that just disappears.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Mutex;

use crate::i18n::tf;

/// Message and call stack of the last panic nobody was prepared for.
static LAST: Mutex<Option<(String, String)>> = Mutex::new(None);

pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        // The viewport and the previews deal with a broken game or model on their own.
        if engine::panics::is_caught() || std::thread::current().name() != Some("main") {
            return;
        }
        let payload = info.payload();
        let text = payload.downcast_ref::<&str>().map(|s| (*s).to_owned()).or_else(|| payload.downcast_ref::<String>().cloned());
        let at = info.location().map(|l| format!(" ({}:{})", l.file(), l.line())).unwrap_or_default();
        let stack = std::backtrace::Backtrace::force_capture().to_string();
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((format!("{}{at}", text.unwrap_or_default()), stack));
    }));
}

/// Runs a frame. After a panic `keep` saves what it can, and the program ends with a message.
pub fn guard<T>(app: &mut T, quiet: bool, frame: impl FnOnce(&mut T), keep: impl FnOnce(&mut T)) {
    if catch_unwind(AssertUnwindSafe(|| frame(app))).is_ok() {
        return;
    }
    let (message, stack) = LAST.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    // The state may be broken: one more panic must not stand in the way of the message.
    _ = catch_unwind(AssertUnwindSafe(|| keep(app)));
    let report = write(&message, &stack);
    log::error!("the editor crashed: {message}");
    if !quiet {
        let path = report.map(|p| p.display().to_string()).unwrap_or_default();
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Spark Editor")
            .set_description(tf("app.crashed", &[("error", &message), ("report", &path)]))
            .show();
    }
    std::process::exit(101);
}

fn write(message: &str, stack: &str) -> Option<PathBuf> {
    let dir = dirs::data_local_dir()?.join("Spark").join("crashes");
    engine::crash::save(&dir, &engine::crash::report(&format!("editor: {message}"), stack))
}

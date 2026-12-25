//! Files and dialogs of the operating system.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use mlua::Lua;
use serde_json::{Value as Json, json};

use super::FILE_LIMIT;
use crate::convert::rt;
use crate::loading;

pub(super) fn locked(root: &Path, operation: impl FnOnce() -> Result<Json, String>) -> Result<Json, String> {
    std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
    if !root.symlink_metadata().map_err(|error| error.to_string())?.is_dir() {
        return Err("storage folder is not a real directory".into());
    }
    let path = root.join("storage.lock");
    file_len(&path)?;
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).map_err(|error| error.to_string())?;
    lock.lock().map_err(|error| error.to_string())?;
    operation()
}

pub(super) fn entries(root: &Path) -> Result<Vec<(String, u64)>, String> {
    let mut list = Vec::new();
    for item in root.read_dir().map_err(|error| error.to_string())? {
        let item = item.map_err(|error| error.to_string())?;
        let file_name = item.file_name();
        if let Some(name) = file_name.to_str().and_then(|name| name.strip_prefix("item-"))
            && let Some(size) = file_len(&item.path())?
        {
            list.push((name.to_owned(), size));
        }
    }
    list.sort();
    Ok(list)
}

pub(super) fn file_len(path: &Path) -> Result<Option<u64>, String> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata.len())),
        Ok(_) => Err("expected a regular file".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

pub(super) fn read_text(path: &Path) -> Result<String, String> {
    if file_len(path)?.is_some_and(|size| size > FILE_LIMIT as u64) {
        return Err("file is larger than 1 MiB".into());
    }
    let mut data = Vec::new();
    File::open(path).and_then(|file| file.take(FILE_LIMIT as u64 + 1).read_to_end(&mut data)).map_err(|error| error.to_string())?;
    if data.len() > FILE_LIMIT {
        return Err("file is larger than 1 MiB".into());
    }
    String::from_utf8(data).map_err(|_| "file is not UTF-8".into())
}

pub(super) fn write_text(path: &Path, text: &str, cancel: &AtomicBool) -> Result<(), String> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    file_len(path)?;
    let parent = path.parent().ok_or("missing output folder")?;
    let temp = parent.join(format!(".spark-write-{}-{}.tmp", std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&temp).map_err(|error| error.to_string())?;
    let result = file.write_all(text.as_bytes()).and_then(|_| file.sync_all());
    drop(file);
    let result = result
        .and_then(|_| if cancel.load(Ordering::Relaxed) { Err(std::io::Error::other("cancelled")) } else { std::fs::rename(&temp, path) });
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|error| error.to_string())
}

pub(super) fn remove_file(path: &Path) -> Result<(), String> {
    std::fs::remove_file(path).map_err(|error| error.to_string())
}

static DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

struct DialogPermit;

impl DialogPermit {
    fn take() -> mlua::Result<Self> {
        if DIALOG_OPEN.swap(true, Ordering::AcqRel) {
            return Err(rt("a file dialog is already open"));
        }
        Ok(Self)
    }
}

impl Drop for DialogPermit {
    fn drop(&mut self) {
        DIALOG_OPEN.store(false, Ordering::Release);
    }
}

fn dialog(title: &str) -> rfd::FileDialog {
    rfd::FileDialog::new().set_title(title).add_filter("Text", &["txt", "csv", "json", "md"])
}

pub(super) fn open_dialog(lua: &Lua, title: String) -> mlua::Result<loading::LuaLoading> {
    let permit = DialogPermit::take()?;
    loading::service(lua, "dialog", move |cancel| {
        let _permit = permit;
        let Some(path) = dialog(&title).pick_file() else { return Ok(Json::Null) };
        if cancel.load(Ordering::Relaxed) {
            return Ok(Json::Null);
        }
        Ok(json!({"name": path.file_name().unwrap_or_default().to_string_lossy(), "text": read_text(&path)?}))
    })
}

pub(super) fn save_dialog(lua: &Lua, text: String, title: String) -> mlua::Result<loading::LuaLoading> {
    let permit = DialogPermit::take()?;
    loading::service(lua, "dialog", move |cancel| {
        let _permit = permit;
        let Some(path) = dialog(&title).save_file() else { return Ok(Json::Bool(false)) };
        write_text(&path, &text, &cancel)?;
        Ok(Json::Bool(true))
    })
}

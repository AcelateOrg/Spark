//! Files and dialogs of a browser: the player's folder in memory ([`web_disk`], which the page keeps in its database), a
//! file the player picks, and a file the page downloads.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use js_sys::{Array, Uint8Array};
use mlua::Lua;
use serde_json::{Value as Json, json};
use spark_core::web_disk;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{Blob, HtmlAnchorElement, HtmlInputElement, Url};

use super::FILE_LIMIT;
use crate::convert::rt;
use crate::loading;

/// One page and one thread: nothing to lock.
pub(super) fn locked(_root: &Path, operation: impl FnOnce() -> Result<Json, String>) -> Result<Json, String> {
    operation()
}

pub(super) fn entries(root: &Path) -> Result<Vec<(String, u64)>, String> {
    Ok(web_disk::list(root).into_iter().filter_map(|(name, size)| Some((name.strip_prefix("item-")?.to_string(), size))).collect())
}

pub(super) fn file_len(path: &Path) -> Result<Option<u64>, String> {
    Ok(web_disk::size(path))
}

pub(super) fn read_text(path: &Path) -> Result<String, String> {
    String::from_utf8(web_disk::read(path).ok_or("no such file")?).map_err(|_| "file is not UTF-8".into())
}

pub(super) fn write_text(path: &Path, text: &str, _cancel: &AtomicBool) -> Result<(), String> {
    web_disk::write(path, text.as_bytes());
    Ok(())
}

pub(super) fn remove_file(path: &Path) -> Result<(), String> {
    web_disk::remove(path);
    Ok(())
}

fn js(error: JsValue) -> String {
    error.dyn_ref::<js_sys::Error>().map_or_else(|| format!("{error:?}"), |e| String::from(e.message()))
}

fn element<T: JsCast>(tag: &str) -> Result<T, String> {
    let document = web_sys::window().and_then(|w| w.document()).ok_or("no page")?;
    document.create_element(tag).map_err(js)?.dyn_into().map_err(|_| format!("no <{tag}> in this browser"))
}

/// A browser names its dialog itself, so the title is not shown.
pub(super) fn open_dialog(lua: &Lua, _title: String) -> mlua::Result<loading::LuaLoading> {
    let input: HtmlInputElement = element("input").map_err(rt)?;
    input.set_type("file");
    input.set_accept(".txt,.csv,.json,.md");
    loading::awaited(lua, "dialog", move |answer, _| {
        spawn_local(async move {
            let asked = js_sys::Promise::new(&mut |done, _| {
                for event in ["change", "cancel"] {
                    let _ = input.add_event_listener_with_callback(event, &done);
                }
            });
            input.click();
            let picked = async {
                JsFuture::from(asked).await.map_err(js)?;
                let Some(file) = input.files().and_then(|files| files.get(0)) else { return Ok(Json::Null) };
                if file.size() > FILE_LIMIT as f64 {
                    return Err("file is larger than 1 MiB".into());
                }
                let data = Uint8Array::new(&JsFuture::from(file.array_buffer()).await.map_err(js)?).to_vec();
                let text = String::from_utf8(data).map_err(|_| "file is not UTF-8".to_string())?;
                Ok(json!({ "name": file.name(), "text": text }))
            };
            answer.give(picked.await);
        });
    })
}

/// The browser saves the file with its downloads, or asks where, as the player has set it up.
pub(super) fn save_dialog(lua: &Lua, text: String, title: String) -> mlua::Result<loading::LuaLoading> {
    let download = move || {
        let blob = Blob::new_with_str_sequence(&Array::of1(&text.as_str().into())).map_err(js)?;
        let url = Url::create_object_url_with_blob(&blob).map_err(js)?;
        let link: HtmlAnchorElement = element("a")?;
        link.set_href(&url);
        let name: String = title.chars().map(|c| if c.is_alphanumeric() || " -_.".contains(c) { c } else { '_' }).collect();
        link.set_download(&if name.contains('.') { name } else { format!("{name}.txt") });
        link.click();
        // The download has its own hold on the data by the time a timer runs.
        let forget = Closure::once_into_js(move || Url::revoke_object_url(&url));
        let window = web_sys::window().ok_or("no page")?;
        window.set_timeout_with_callback_and_timeout_and_arguments_0(forget.unchecked_ref(), 60_000).map_err(js)?;
        Ok(Json::Bool(true))
    };
    loading::awaited(lua, "dialog", move |answer, _| answer.give(download()))
}

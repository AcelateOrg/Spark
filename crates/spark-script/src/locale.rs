//! `tr("key", params?)` and `locale`: texts of the game in several languages.
//!
//! ```lua
//! locale.load("locales/texts.csv")      -- key,en,ru
//! locale.language = "ru"
//! draw.text(tr("menu.play"), 20, 20)
//! draw.text(tr("coins", { count = 3 }), 20, 50)
//! ```

use std::collections::BTreeMap;

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use serde_json::Value as Json;

use crate::convert::*;

pub(crate) fn missing_keys(lua: &Lua) -> Vec<String> {
    with(lua, |w| Ok(w.locale.missing())).unwrap_or_default()
}

struct LocaleRef;

impl UserData for LocaleRef {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("language", |lua, _| with(lua, |w| Ok(w.locale.language.clone())));
        f.add_field_method_set("language", |lua, _, v: String| {
            with(lua, |w| {
                w.locale.language = v;
                Ok(())
            })
        });
        f.add_field_method_get("fallback", |lua, _| with(lua, |w| Ok(w.locale.fallback.clone())));
        f.add_field_method_set("fallback", |lua, _, v: String| {
            with(lua, |w| {
                w.locale.fallback = v;
                Ok(())
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_function("load", |lua, (path, language): (String, Option<String>)| {
            let full = with(lua, |w| w.assets.resolve(&path).map_err(|e| rt(format!("locale.load: {e}"))))?;
            let text = crate::untimed(|| spark_core::vfs::read_string(&full)).map_err(|e| rt(format!("locale.load: {e}")))?;
            if path.to_ascii_lowercase().ends_with(".csv") {
                if language.is_some() {
                    return Err(rt("locale.load: a .csv file names its languages in the first line"));
                }
                return with(lua, |w| w.locale.add_csv(&text, &path).map_err(|e| rt(format!("locale.load: {e}"))));
            }
            // "locales/ru.json" is Russian.
            let stem = std::path::Path::new(&path).file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
            let json: Json = serde_json::from_str(&text).map_err(|e| rt(format!("locale.load: {path}: {e}")))?;
            let language = language.unwrap_or(stem);
            with(lua, |w| w.locale.add_json(&language, "", &json, &path).map_err(|e| rt(format!("locale.load: {e}"))))
        });
        m.add_function("languages", |lua, ()| with(lua, |w| Ok(w.locale.languages())));
        m.add_function("has", |lua, key: String| with(lua, |w| Ok(w.locale.has(&key))));
        m.add_function("asset", |lua, path: String| with(lua, |w| Ok(w.locale.asset(&w.assets, &path))));
        m.add_meta_method(MetaMethod::Index, |_, _, k: String| -> LuaResult<Value> {
            Err(rt(format!("locale has no member '{k}' (language, fallback, load, languages, has, asset)")))
        });
    }
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set("locale", LocaleRef)?;
    g.set(
        "tr",
        lua.create_function(|lua, (key, params): (String, Option<Table>)| {
            let (mut map, mut count) = (BTreeMap::new(), None);
            for pair in params.iter().flat_map(|t| t.pairs::<String, Value>()) {
                let (k, v) = pair?;
                if k == "count" {
                    count = Some(to_num64(&v, "tr: count")?);
                }
                map.insert(k, v.to_string()?);
            }
            with(lua, |w| Ok(w.locale.tr(&key, &map, count)))
        })?,
    )
}

//! `tr("key", params?)` and `locale`: texts of the game in several languages.
//!
//! ```lua
//! locale.load("locales/texts.csv")      -- key,en,ru
//! locale.language = "ru"
//! draw.text(tr("menu.play"), 20, 20)
//! draw.text(tr("coins", { count = 3 }), 20, 50)
//! ```

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use serde_json::Value as Json;

use crate::convert::*;

#[derive(Clone, Debug, PartialEq)]
enum Text {
    One(String),
    /// Plural forms by category (`one`, `few`, `many`, `other`...).
    Plural(BTreeMap<String, String>),
}

struct Locale {
    language: String,
    fallback: String,
    texts: BTreeMap<String, BTreeMap<String, Text>>,
    /// Missing keys said once.
    missing: BTreeSet<String>,
}

impl Default for Locale {
    fn default() -> Self {
        Self { language: "en".into(), fallback: "en".into(), texts: BTreeMap::new(), missing: BTreeSet::new() }
    }
}

/// Most missing keys remembered (and reported).
const MAX_MISSING: usize = 1000;

const PLURALS: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];

/// The plural category of a count (CLDR rules of the common language families).
fn plural(language: &str, n: f64) -> &'static str {
    let whole = n.fract() == 0.0;
    let i = n.abs() as u64;
    let base = language.split(['-', '_']).next().unwrap_or(language);
    match base {
        "ja" | "zh" | "ko" | "vi" | "th" | "id" | "ms" => "other",
        "ru" | "uk" | "be" | "sr" | "hr" | "bs" if whole => match (i % 10, i % 100) {
            (1, t) if t != 11 => "one",
            (2..=4, t) if !(12..=14).contains(&t) => "few",
            _ => "many",
        },
        "pl" if whole => match (i % 10, i % 100) {
            _ if i == 1 => "one",
            (2..=4, t) if !(12..=14).contains(&t) => "few",
            _ => "many",
        },
        "cs" | "sk" if whole => match i {
            1 => "one",
            2..=4 => "few",
            _ => "other",
        },
        "fr" | "pt" if i <= 1 => "one",
        "ru" | "uk" | "be" | "sr" | "hr" | "bs" | "pl" | "cs" | "sk" | "fr" | "pt" => "other",
        "ar" if whole => match (i, i % 100) {
            (0, _) => "zero",
            (1, _) => "one",
            (2, _) => "two",
            (_, 3..=10) => "few",
            (_, 11..) => "many",
            _ => "other",
        },
        _ if whole && i == 1 => "one",
        _ => "other",
    }
}

impl Locale {
    fn add_json(&mut self, language: &str, prefix: &str, v: &Json, file: &str) -> Result<(), String> {
        let Json::Object(m) = v else { return Err(format!("{file}: expected an object of texts")) };
        for (k, v) in m {
            let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
            match v {
                Json::String(s) => {
                    self.texts.entry(language.into()).or_default().insert(key, Text::One(s.clone()));
                }
                Json::Object(o) if o.contains_key("other") && o.iter().all(|(k, v)| PLURALS.contains(&k.as_str()) && v.is_string()) => {
                    let forms = o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect();
                    self.texts.entry(language.into()).or_default().insert(key, Text::Plural(forms));
                }
                Json::Object(_) => self.add_json(language, &key, v, file)?,
                _ => return Err(format!("{file}: '{key}' must be a text, plural forms or a group of texts")),
            }
        }
        Ok(())
    }

    /// Rows `key,en,ru`; a plural form is a row of its own: `coins#one`.
    fn add_csv(&mut self, text: &str, file: &str) -> Result<(), String> {
        let mut rows = csv(text.trim_start_matches('\u{feff}')).map_err(|e| format!("{file}: {e}"))?.into_iter();
        let head = rows.next().ok_or_else(|| format!("{file}: empty file"))?;
        if head.first().map(String::as_str) != Some("key") || head.len() < 2 {
            return Err(format!("{file}: the first line must be 'key,<language>,<language>...'"));
        }
        for (n, row) in rows.enumerate() {
            if row.len() > head.len() {
                return Err(format!("{file}: row {} has more columns than the first line (quote texts with commas)", n + 2));
            }
            let (key, form) = match row[0].split_once('#') {
                Some((k, f)) if PLURALS.contains(&f) => (k, Some(f)),
                Some((_, f)) => return Err(format!("{file}: row {}: unknown plural form '{f}' ({})", n + 2, PLURALS.join(", "))),
                None => (row[0].as_str(), None),
            };
            for (lang, value) in head.iter().zip(&row).skip(1).filter(|(_, v)| !v.is_empty()) {
                let texts = self.texts.entry(lang.clone()).or_default();
                match form {
                    None => {
                        texts.insert(key.into(), Text::One(value.clone()));
                    }
                    Some(f) => match texts.entry(key.into()).or_insert_with(|| Text::Plural(BTreeMap::new())) {
                        Text::Plural(forms) => {
                            forms.insert(f.into(), value.clone());
                        }
                        one => *one = Text::Plural(BTreeMap::from([(f.to_string(), value.clone())])),
                    },
                }
            }
        }
        Ok(())
    }

    fn find(&self, key: &str) -> Option<(&Text, &str)> {
        // "pt-BR" falls back to "pt", then to the fallback language.
        let base = self.language.split(['-', '_']).next().unwrap_or_default();
        [self.language.as_str(), base, self.fallback.as_str()].into_iter().find_map(|l| Some((self.texts.get(l)?.get(key)?, l)))
    }

    fn tr(&mut self, key: &str, params: &BTreeMap<String, String>, count: Option<f64>) -> String {
        let Some((text, language)) = self.find(key) else {
            // Said once per key; keys made up at run time (`tr("item_" .. id)`) cannot grow the list without end.
            if self.missing.len() < MAX_MISSING && self.missing.insert(format!("{}/{key}", self.language)) {
                log::warn!("tr: no text for '{key}' in '{}' or '{}'", self.language, self.fallback);
                if self.missing.len() == MAX_MISSING {
                    log::warn!("tr: {MAX_MISSING} keys without a text; more are not reported");
                }
            }
            return key.to_string();
        };
        let text = match text {
            Text::One(s) => s,
            Text::Plural(forms) => {
                let form = count.map_or("other", |n| plural(language, n));
                forms.get(form).or_else(|| forms.get("other")).or_else(|| forms.values().next()).map_or(key, String::as_str)
            }
        };
        substitute(text, params)
    }
}

/// `{name}` is replaced; `{{` is a brace; an unknown name stays as it is.
fn substitute(text: &str, params: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        if let Some(r) = rest.strip_prefix('{') {
            out.push('{');
            rest = r;
            continue;
        }
        match rest.find('}').and_then(|end| Some((params.get(&rest[..end])?, end))) {
            Some((v, end)) => {
                out.push_str(v);
                rest = &rest[end + 1..];
            }
            None => out.push('{'),
        }
    }
    out.push_str(rest);
    out
}

/// RFC 4180 CSV: quoted fields may hold commas, line breaks and `""`.
fn csv(text: &str) -> Result<Vec<Vec<String>>, String> {
    let (mut rows, mut row, mut field, mut quoted, mut line) = (Vec::new(), Vec::new(), String::new(), false, 1);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        line += u32::from(c == '\n');
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut field)),
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            '\r' if !quoted && chars.peek() == Some(&'\n') => {}
            c => field.push(c),
        }
    }
    if quoted {
        return Err(format!("a quote is never closed (line {line})"));
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows.retain(|r: &Vec<String>| r.iter().any(|f| !f.is_empty()));
    Ok(rows)
}

fn locale(lua: &Lua) -> LuaResult<mlua::AppDataRef<'_, RefCell<Locale>>> {
    lua.app_data_ref::<RefCell<Locale>>().ok_or_else(|| rt("locale is not available"))
}

pub(crate) fn missing_keys(lua: &Lua) -> Vec<String> {
    locale(lua).map(|l| l.borrow().missing.iter().cloned().collect()).unwrap_or_default()
}

struct LocaleRef;

impl UserData for LocaleRef {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("language", |lua, _| Ok(locale(lua)?.borrow().language.clone()));
        f.add_field_method_set("language", |lua, _, v: String| {
            locale(lua)?.try_borrow_mut().map_err(|_| rt("spark: locale is busy (nested call)"))?.language = v;
            Ok(())
        });
        f.add_field_method_get("fallback", |lua, _| Ok(locale(lua)?.borrow().fallback.clone()));
        f.add_field_method_set("fallback", |lua, _, v: String| {
            locale(lua)?.try_borrow_mut().map_err(|_| rt("spark: locale is busy (nested call)"))?.fallback = v;
            Ok(())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_function("load", |lua, (path, language): (String, Option<String>)| {
            let full = with(lua, |w| w.assets.resolve(&path).map_err(|e| rt(format!("locale.load: {e}"))))?;
            let text = crate::untimed(|| spark_core::vfs::read_string(&full)).map_err(|e| rt(format!("locale.load: {e}")))?;
            let l = locale(lua)?;
            let mut l_guard = l.try_borrow_mut().map_err(|_| rt("spark: locale is busy (nested call)"))?;
            let l: &mut Locale = &mut l_guard;
            if path.to_ascii_lowercase().ends_with(".csv") {
                if language.is_some() {
                    return Err(rt("locale.load: a .csv file names its languages in the first line"));
                }
                l.add_csv(&text, &path).map_err(|e| rt(format!("locale.load: {e}")))
            } else {
                // "locales/ru.json" is Russian.
                let stem = std::path::Path::new(&path).file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
                let json: Json = serde_json::from_str(&text).map_err(|e| rt(format!("locale.load: {path}: {e}")))?;
                l.add_json(&language.unwrap_or(stem), "", &json, &path).map_err(|e| rt(format!("locale.load: {e}")))
            }
        });
        m.add_function("languages", |lua, ()| Ok(locale(lua)?.borrow().texts.keys().cloned().collect::<Vec<_>>()));
        m.add_function("has", |lua, key: String| Ok(locale(lua)?.borrow().find(&key).is_some()));
        m.add_meta_method(MetaMethod::Index, |_, _, k: String| -> LuaResult<Value> {
            Err(rt(format!("locale has no member '{k}' (language, fallback, load, languages, has)")))
        });
    }
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    lua.set_app_data(RefCell::new(Locale::default()));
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
            Ok(locale(lua)?.try_borrow_mut().map_err(|_| rt("spark: locale is busy (nested call)"))?.tr(&key, &map, count))
        })?,
    )
}

//! Texts of a game in several languages: `key` -> text, with plural forms, from CSV and JSON files; and files that
//! have a copy per language.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as Json;

#[derive(Clone, Debug, PartialEq)]
enum Text {
    One(String),
    /// Plural forms by category (`one`, `few`, `many`, `other`...).
    Plural(BTreeMap<String, String>),
}

/// The language of a game and its texts.
#[derive(Clone, Debug)]
pub struct Locale {
    pub language: String,
    /// Where a text that has no translation comes from.
    pub fallback: String,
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
        "cs" | "sk" | "lt" if !whole => "many",
        "sl" if !whole => "few",
        "ru" | "uk" | "be" | "sr" | "hr" | "bs" | "pl" | "fr" | "pt" => "other",
        "lt" if whole => match (i % 10, i % 100) {
            (1, t) if !(11..=19).contains(&t) => "one",
            (2..=9, t) if !(11..=19).contains(&t) => "few",
            _ => "other",
        },
        "lv" if whole => match (i % 10, i % 100) {
            (0, _) | (_, 11..=19) => "zero",
            (1, _) => "one",
            _ => "other",
        },
        "ro" if whole => match (i, i % 100) {
            (1, _) => "one",
            (0, _) | (_, 1..=19) => "few",
            _ => "other",
        },
        "sl" if whole => match i % 100 {
            1 => "one",
            2 => "two",
            3 | 4 => "few",
            _ => "other",
        },
        "he" if whole && i == 2 => "two",
        "cy" if whole => match i {
            0 => "zero",
            1 => "one",
            2 => "two",
            3 => "few",
            6 => "many",
            _ => "other",
        },
        "ga" if whole => match i {
            1 => "one",
            2 => "two",
            3..=6 => "few",
            7..=10 => "many",
            _ => "other",
        },
        "hi" | "fa" | "bn" if n.abs() <= 1.0 => "one",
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
    pub fn add_json(&mut self, language: &str, prefix: &str, v: &Json, file: &str) -> Result<(), String> {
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
    pub fn add_csv(&mut self, text: &str, file: &str) -> Result<(), String> {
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

    /// The text of a key with its `{parameters}`; `count` picks the plural form.
    pub fn tr(&mut self, key: &str, params: &BTreeMap<String, String>, count: Option<f64>) -> String {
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

    pub fn has(&self, key: &str) -> bool {
        self.find(key).is_some()
    }

    /// The text of `key` when it is one, else `key` itself: for texts that may be written out in full.
    pub fn text(&self, key: &str) -> String {
        match self.find(key) {
            Some((Text::One(s), _)) => substitute(s, &BTreeMap::new()),
            Some((Text::Plural(forms), _)) => forms.get("other").cloned().unwrap_or_else(|| key.to_string()),
            None => key.to_string(),
        }
    }

    /// Languages some text was loaded for.
    pub fn languages(&self) -> Vec<String> {
        self.texts.keys().cloned().collect()
    }

    /// Keys that were asked for and have no text, as `language/key`.
    pub fn missing(&self) -> Vec<String> {
        self.missing.iter().cloned().collect()
    }

    /// The file of an asset in the current language: a recorded line, a sign with writing on it. For `voice/hi.ogg` in
    /// Russian that is `voice/ru/hi.ogg` or `voice/hi.ru.ogg`; then the same in the fallback language; then the file
    /// itself.
    pub fn asset(&self, assets: &crate::Assets, path: &str) -> String {
        let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
        let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
        let base = self.language.split(['-', '_']).next().unwrap_or_default();
        let slash = if dir.is_empty() { "" } else { "/" };
        for language in [self.language.as_str(), base, self.fallback.as_str()].into_iter().filter(|l| !l.is_empty()) {
            for found in [format!("{dir}{slash}{language}/{name}"), format!("{dir}{slash}{stem}.{language}.{extension}")] {
                if assets.resolve(&found).is_ok_and(|full| crate::vfs::is_file(&full)) {
                    return found;
                }
            }
        }
        path.to_string()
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

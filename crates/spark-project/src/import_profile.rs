//! Project-local, data-only texture and model import rules. Paths are keys in the asset scan, never instructions to open files.
//! The editor, importer and exporters share this parser and the engine's existing cache format.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;

use spark_core::texture_import::Format;
use spark_core::{ImageData, model_import};

use crate::assets::Entry;

pub const FILE: &str = "spark.import.toml";
pub const FORMAT_VERSION: i64 = 1;
pub const MAX_PROFILE_BYTES: u64 = 1024 * 1024;
pub const INVALID_PROFILE_CODE: &str = "SPK-1608";

const ROOT_KEYS: &[&str] = &["format_version", "require_on_export", "textures", "models"];
const TEXTURE_KEYS: &[&str] = &["role", "codec"];
const MODEL_KEYS: &[&str] = &["lod", "virtual"];
const ROLES: [TextureRole; 2] = [TextureRole::Color, TextureRole::Normal];
const CODECS: [Format; 4] = [Format::None, Format::Bc3, Format::Bc5, Format::Bc7];

/// The data-only extension contract for tools. Use the same keys, labels, compatibility
/// check and source lists that validate an author's file, not a second CLI grammar.
pub fn schema() -> serde_json::Value {
    let codecs_by_role: BTreeMap<_, _> = ROLES
        .into_iter()
        .map(|role| {
            let allowed = CODECS.into_iter().filter(|codec| role.allows(*codec)).map(Format::label).collect::<Vec<_>>();
            (role.label(), allowed)
        })
        .collect();
    serde_json::json!({
        "file": FILE, "format_version": FORMAT_VERSION, "max_bytes": MAX_PROFILE_BYTES, "invalid_code": INVALID_PROFILE_CODE,
        "keys": ROOT_KEYS, "required": ["format_version"],
        "paths": {"base": "game", "case_sensitive": true, "separator": "/", "wildcards": false},
        "require_on_export": {"default": ImportProfile::default().require_on_export(), "applies_to": ["textures.codec", "models.lod", "models.virtual"]},
        "textures": {
            "extensions": ImageData::SOURCE_EXTENSIONS, "keys": TEXTURE_KEYS, "required": ["role"],
            "codecs_by_role": codecs_by_role, "codec_default": "flags"
        },
        "models": {"extensions": model_import::SOURCE_EXTENSIONS, "keys": MODEL_KEYS, "required": [], "lod": [false, true], "virtual": [false, true]}
    })
}

/// Use one stable diagnostic for profile errors across editor, import and export.
/// Selector, cache and source failures are not profile errors.
pub fn invalid(detail: impl std::fmt::Display) -> String {
    format!("{INVALID_PROFILE_CODE}: {FILE}: {detail}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureRole {
    Color,
    Normal,
}

impl TextureRole {
    pub fn label(self) -> &'static str {
        match self {
            Self::Color => "color",
            Self::Normal => "normal",
        }
    }

    /// The pre-profile convention: rock_Normal and rock.n qualify, normal alone does not.
    pub fn infer(path: &Path) -> Self {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        if let Some((base, suffix)) = stem.rsplit_once(['_', '-', '.'])
            && !base.is_empty()
            && ["normal", "nrm", "norm", "n"].iter().any(|word| suffix.eq_ignore_ascii_case(word))
        {
            Self::Normal
        } else {
            Self::Color
        }
    }

    fn allows(self, codec: Format) -> bool {
        codec == Format::None || codec.two_channel() == (self == Self::Normal)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureRule {
    pub role: TextureRole,
    /// Missing = inherit the role's command-line setting. Some(Format::None) pins uncompressed data.
    pub codec: Option<Format>,
}

impl TextureRule {
    /// Compare a decoded artifact, including the importer's documented fallback for partial 4x4 blocks.
    pub fn accepts(self, actual: Format, width: u32, height: u32) -> bool {
        self.role.allows(actual) && actual == self.codec.unwrap_or(actual).effective(width, height)
    }
}

/// An explicit LOD override. Without a rule the importer keeps its automatic policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelRule {
    pub lod: bool,
    /// `virtual`: virtual geometry, clusters that are streamed and refined on the GPU.
    pub clusters: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportProfile {
    textures: BTreeMap<String, TextureRule>,
    models: BTreeMap<String, ModelRule>,
    require_on_export: bool,
}

impl ImportProfile {
    /// A missing file keeps old projects on automatic import. A malformed file never silently falls back.
    pub fn load(root: &Path) -> Result<Self, String> {
        let path = root.join(FILE);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(invalid(e)),
            Ok(m) if !m.is_file() || m.len() > MAX_PROFILE_BYTES => {
                return Err(invalid("expected a regular file of at most 1 MiB"));
            }
            Ok(_) => {}
        }
        // Bound the read itself too: a file may grow between the metadata check and open.
        let mut text = String::new();
        fs::File::open(path).map_err(invalid)?.take(MAX_PROFILE_BYTES + 1).read_to_string(&mut text).map_err(invalid)?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        if text.len() > MAX_PROFILE_BYTES as usize {
            return Err(invalid("expected at most 1 MiB"));
        }
        let table = text.parse::<toml::Table>().map_err(invalid)?;
        if table.get("format_version").and_then(toml::Value::as_integer) != Some(FORMAT_VERSION) {
            return Err(invalid(format_args!("expected format_version = {FORMAT_VERSION}")));
        }
        known(&table, ROOT_KEYS).map_err(invalid)?;
        let require_on_export = match table.get("require_on_export") {
            Some(v) => v.as_bool().ok_or_else(|| invalid("require_on_export must be true or false"))?,
            None => false,
        };
        let mut textures = BTreeMap::new();
        if let Some(value) = table.get("textures") {
            let entries = value.as_table().ok_or_else(|| invalid("expected a [textures] table"))?;
            for (path, entry) in entries {
                let rule = parse_rule(path, entry).map_err(|e| invalid(format_args!("textures[{path:?}]: {e}")))?;
                textures.insert(path.clone(), rule);
            }
        }
        let mut models = BTreeMap::new();
        if let Some(value) = table.get("models") {
            let entries = value.as_table().ok_or_else(|| invalid("expected a [models] table"))?;
            for (path, entry) in entries {
                let rule = parse_model_rule(path, entry).map_err(|e| invalid(format_args!("models[{path:?}]: {e}")))?;
                models.insert(path.clone(), rule);
            }
        }
        Ok(Self { textures, models, require_on_export })
    }

    /// Enforce explicitly pinned import settings on export only when the author opted in.
    pub fn require_on_export(&self) -> bool {
        self.require_on_export
    }

    pub fn textures(&self) -> impl Iterator<Item = (&str, TextureRule)> {
        self.textures.iter().map(|(path, rule)| (path.as_str(), *rule))
    }

    pub fn get(&self, path: &str) -> Option<TextureRule> {
        self.textures.get(path).copied()
    }

    pub fn models(&self) -> impl Iterator<Item = (&str, ModelRule)> {
        self.models.iter().map(|(path, rule)| (path.as_str(), *rule))
    }

    pub fn model(&self, path: &str) -> Option<ModelRule> {
        self.models.get(path).copied()
    }

    /// Resolve a project-relative path as spelled by the asset scan, including case and '/' separators.
    pub fn resolve(&self, path: &str) -> TextureRule {
        self.get(path).unwrap_or_else(|| TextureRule { role: TextureRole::infer(Path::new(path)), codec: None })
    }

    fn rule_paths(&self) -> BTreeSet<&str> {
        self.textures.keys().chain(self.models.keys()).map(String::as_str).collect()
    }

    /// Reject stale paths and case mismatches before the importer writes even its first cache file.
    pub fn validate_paths(&self, entries: &[Entry]) -> Result<(), String> {
        let mut missing = self.rule_paths();
        for entry in entries {
            if missing.is_empty() {
                return Ok(());
            }
            if importable(&entry.path, entry.kind) {
                missing.remove(entry.path.as_str());
            }
        }
        check_missing(&missing)
    }

    /// Validate every profile key before any write, even for one selected asset.
    /// A selector is a lookup in the scan, never a path for the importer to open.
    pub fn import_entries(&self, root: &Path, selected: Option<&str>) -> Result<Vec<Entry>, String> {
        let mut missing = self.rule_paths();
        let mut case_match = None;
        let entries = crate::assets::scan_matching(root, |name, kind| {
            if !importable(name, kind) {
                return false;
            }
            missing.remove(name);
            if let Some(key) = selected
                && name != key
            {
                if key.eq_ignore_ascii_case(name) {
                    case_match = Some(name.to_string());
                }
                return false;
            }
            true
        })?;
        check_missing(&missing)?;
        if let Some(key) = selected
            && entries.is_empty()
        {
            if let Some(name) = case_match {
                return Err(format!("asset paths are case-sensitive; use --asset {name:?} instead of {key:?}"));
            }
            return Err(format!(
                "no importable asset {key:?}; pass a game-relative PNG, JPEG, BMP, WebP, glTF, GLB or .blend path from spark assets"
            ));
        }
        Ok(entries)
    }
}

// The registry also tracks e.g. OBJ and FBX as models, but they have no model importer.
fn importable(name: &str, kind: &str) -> bool {
    match kind {
        "texture" => ImageData::is_source(Path::new(name)),
        "model" => model_import::supported(Path::new(name)),
        _ => false,
    }
}

fn check_missing(missing: &BTreeSet<&str>) -> Result<(), String> {
    if let Some(path) = missing.first() {
        let kind = if model_import::supported(Path::new(path)) { "model" } else { "texture" };
        return Err(invalid(format_args!("no scanned {kind} {path:?}; check the spelling and case, or remove its rule")));
    }
    Ok(())
}

/// Stage an edit against the author's actual document, not a serialization of the
/// parsed rules. The editor owns save/conflict handling; these helpers never do I/O.
pub fn with_texture_rule(text: &str, path: &str, rule: TextureRule) -> Result<String, String> {
    edit_texture_rule(text, path, Some(rule))
}

/// Removing the override restores suffix inference, including after future renames.
pub fn without_texture_rule(text: &str, path: &str) -> Result<String, String> {
    edit_texture_rule(text, path, None)
}

pub fn with_model_rule(text: &str, path: &str, rule: ModelRule) -> Result<String, String> {
    edit_model_rule(text, path, Some(rule))
}

/// Removing the override restores the importer's automatic LOD policy.
pub fn without_model_rule(text: &str, path: &str) -> Result<String, String> {
    edit_model_rule(text, path, None)
}

fn edit_model_rule(text: &str, path: &str, rule: Option<ModelRule>) -> Result<String, String> {
    check_model_path(path).map_err(|e| invalid(format_args!("models[{path:?}]: {e}")))?;
    edit_rule(
        text,
        path,
        "models",
        rule,
        |p| &mut p.models,
        |entry, rule| {
            set(entry, "lod", rule.lod);
            if rule.clusters {
                set(entry, "virtual", true);
            } else {
                entry.remove("virtual");
            }
        },
    )
}

fn edit_texture_rule(text: &str, path: &str, rule: Option<TextureRule>) -> Result<String, String> {
    check_texture_path(path).map_err(|e| invalid(format_args!("textures[{path:?}]: {e}")))?;
    edit_rule(
        text,
        path,
        "textures",
        rule,
        |p| &mut p.textures,
        |entry, rule| {
            set(entry, "role", rule.role.label());
            match rule.codec {
                Some(codec) => set(entry, "codec", codec.label()),
                None => {
                    entry.remove("codec");
                }
            }
        },
    )
}

fn set(table: &mut dyn toml_edit::TableLike, key: &str, value: impl Into<toml_edit::Value>) {
    use toml_edit::Item;
    let mut new = value.into();
    if let Some(old) = table.get_mut(key).and_then(Item::as_value_mut) {
        // Preserve the original quoting of an unchanged texture field.
        if old.as_str().is_some() && old.as_str() == new.as_str() {
            return;
        }
        *new.decor_mut() = old.decor().clone();
        *old = new;
    } else {
        table.insert(key, Item::Value(new));
    }
}

fn edit_rule<R: Copy + PartialEq>(
    text: &str,
    path: &str,
    section: &str,
    rule: Option<R>,
    rules: fn(&mut ImportProfile) -> &mut BTreeMap<String, R>,
    update: fn(&mut dyn toml_edit::TableLike, R),
) -> Result<String, String> {
    use toml_edit::{DocumentMut, InlineTable, Item};

    let mut profile = if text.trim().is_empty() { ImportProfile::default() } else { ImportProfile::parse(text)? };
    let expected = rules(&mut profile);
    if expected.get(path).copied() == rule {
        return Ok(text.to_owned());
    }
    let mut doc = text.parse::<DocumentMut>().map_err(invalid)?;
    let root = doc.as_table_mut();
    root.entry("format_version").or_insert(toml_edit::value(FORMAT_VERSION));
    let entries = root
        .entry(section)
        .or_insert(toml_edit::table())
        .as_table_like_mut()
        .ok_or_else(|| invalid(format_args!("expected a [{section}] table")))?;
    let mut notes = String::new();
    if let Some(rule) = rule {
        if !entries.contains_key(path) {
            entries.insert(path, toml_edit::value(InlineTable::new()));
        }
        let entry =
            entries.get_mut(path).and_then(Item::as_table_like_mut).ok_or_else(|| invalid(format_args!("expected a rule for {path:?}")))?;
        update(entry, rule);
        expected.insert(path.to_owned(), rule);
    } else {
        keep_notes(entries, path, &mut notes);
        entries.remove(path);
        expected.remove(path);
    }
    let mut edited = doc.to_string();
    if !notes.is_empty() {
        if !edited.ends_with('\n') {
            edited.push('\n');
        }
        edited.push_str(&notes);
    }
    let parsed = ImportProfile::parse(&edited)?;
    // Verify the whole profile: a single override must never change another rule or the export policy.
    if parsed != profile {
        return Err(invalid(format_args!("could not apply the rule to {path:?}")));
    }
    Ok(edited)
}

// Comments on the removed key or its fields have no new owner. Keep them as
// standalone notes rather than dropping them or attaching them to another rule.
fn keep_notes(table: &dyn toml_edit::TableLike, path: &str, notes: &mut String) {
    fn append(raw: &toml_edit::RawString, notes: &mut String) {
        for line in raw.as_str().unwrap_or_default().lines().map(str::trim_start).filter(|s| s.starts_with('#')) {
            notes.push_str(line);
            notes.push('\n');
        }
    }
    fn comments(decor: &toml_edit::Decor, notes: &mut String) {
        for raw in [decor.prefix(), decor.suffix()].into_iter().flatten() {
            append(raw, notes);
        }
    }
    if let Some(key) = table.key(path) {
        comments(key.leaf_decor(), notes);
        comments(key.dotted_decor(), notes);
    }
    let Some(item) = table.get(path) else { return };
    if let Some(t) = item.as_table() {
        comments(t.decor(), notes);
    } else if let Some(v) = item.as_value() {
        comments(v.decor(), notes);
    }
    if let Some(fields) = item.as_table_like() {
        for (key, _) in fields.iter() {
            keep_notes(fields, key, notes);
        }
    }
    if let Some(inline) = item.as_inline_table() {
        append(inline.trailing(), notes);
    }
}

fn known(table: &toml::Table, allowed: &[&str]) -> Result<(), String> {
    if let Some(key) = table.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("unknown key {key:?}; expected {}", allowed.join(", ")));
    }
    Ok(())
}

fn relative_path(path: &str) -> bool {
    !path.contains(['\\', ':', '*', '?'])
        && !path.chars().any(char::is_control)
        && !path.split('/').any(|part| matches!(part, "" | "." | ".."))
}

fn check_model_path(path: &str) -> Result<(), String> {
    if !relative_path(path) || !model_import::supported(Path::new(path)) {
        return Err("use a quoted project-relative glTF, GLB or .blend path with '/' separators (no wildcards)".into());
    }
    Ok(())
}

fn parse_model_rule(path: &str, entry: &toml::Value) -> Result<ModelRule, String> {
    check_model_path(path)?;
    let table = entry.as_table().ok_or("expected a table with lod or virtual")?;
    known(table, MODEL_KEYS)?;
    if table.is_empty() {
        return Err("lod must be true or false".into());
    }
    let flag = |key: &str| table.get(key).map_or(Some(false), toml::Value::as_bool).ok_or_else(|| format!("{key} must be true or false"));
    Ok(ModelRule { lod: flag("lod")?, clusters: flag("virtual")? })
}

fn check_texture_path(path: &str) -> Result<(), String> {
    if !relative_path(path) || !ImageData::is_source(Path::new(path)) {
        return Err("use a quoted project-relative image path with '/' separators (no wildcards)".into());
    }
    Ok(())
}

fn parse_rule(path: &str, entry: &toml::Value) -> Result<TextureRule, String> {
    check_texture_path(path)?;
    let table = entry.as_table().ok_or("expected a table with role and optional codec")?;
    known(table, TEXTURE_KEYS)?;
    let role = table
        .get("role")
        .and_then(toml::Value::as_str)
        .and_then(|name| ROLES.into_iter().find(|role| role.label() == name))
        .ok_or("role must be color or normal")?;
    let codec = match table.get("codec") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .and_then(|name| CODECS.into_iter().find(|codec| codec.label() == name))
                .ok_or("codec must be none, bc3, bc5 or bc7")?,
        ),
    };
    if let Some(format) = codec
        && !role.allows(format)
    {
        return Err(format!("{} cannot use {}; color allows none/bc3/bc7, normal allows none/bc5", role.label(), format.label()));
    }
    Ok(TextureRule { role, codec })
}

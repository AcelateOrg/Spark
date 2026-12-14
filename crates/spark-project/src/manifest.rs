//! `game.toml` next to `main.luau`: window title, size, icon, ... (TOML, keys at the top level).
//!
//! ```toml
//! title = "My Game"
//! width = 1280
//! height = 720
//! fullscreen = false
//! icon = "icon.png"
//! splash = true        # "Powered by Spark" intro (off by default)
//! spark = "1.0"        # engine version the game is made for (warning on a mismatch)
//! ```

use std::path::Path;

pub const FILE: &str = "game.toml";
/// Largest window width / height (a bigger one is a typo, and no GPU makes such a window).
pub const MAX_SIZE: u32 = 16384;
const KEYS: &str = "title, name, width, height, fullscreen, vsync, icon, show_fps, splash, save_name, build_name, exclude, \
                    spark, registry, http_hosts, asset_memory_limit_kib, [dependencies]";

#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub title: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fullscreen: bool,
    pub vsync: bool,
    /// Window icon (PNG/JPEG path relative to the game folder).
    pub icon: Option<String>,
    /// FPS counter in the title bar (default: only when no title is set).
    pub show_fps: Option<bool>,
    /// "Powered by Spark" splash before the game starts (default off).
    pub splash: bool,
    /// Folder name for save data (default: the title).
    pub save_name: Option<String>,
    /// Executable / folder / zip name for `spark build` (default: the title).
    pub build_name: Option<String>,
    /// Extra files / folders that `spark build` leaves out.
    pub exclude: Vec<String>,
    /// Engine version the game was made for, e.g. "0.1".
    pub spark: Option<String>,
    /// Package registry index (git URL or local folder); `None` = the default in `spark_project::registry`.
    pub registry: Option<String>,
    /// Exact public HTTPS hostnames allowed by jobs.fetch.
    pub http_hosts: Vec<String>,
    /// Maximum decoded CPU bytes for any imported texture, model or cubemap, in KiB.
    pub asset_memory_limit_kib: Option<u64>,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            title: None,
            width: 1280,
            height: 720,
            fullscreen: false,
            vsync: true,
            icon: None,
            show_fps: None,
            splash: false,
            save_name: None,
            build_name: None,
            exclude: Vec::new(),
            spark: None,
            registry: None,
            http_hosts: Vec::new(),
            asset_memory_limit_kib: None,
        }
    }
}

impl Manifest {
    /// Reads `dir/game.toml` (missing file = defaults).
    pub fn load(dir: &Path) -> Result<Self, String> {
        let path = dir.join(FILE);
        if !spark_core::vfs::is_file(&path) {
            return Ok(Self::default());
        }
        let text = spark_core::vfs::read_string(&path)?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The decoded per-asset budget used by every game runner. An omitted limit stays unlimited.
    pub fn asset_memory_limit_bytes(&self) -> Option<u64> {
        self.asset_memory_limit_kib.map(|kib| kib * 1024)
    }

    /// The window / build title: `title` from game.toml, else the folder name.
    pub fn display_title(&self, dir: &Path) -> String {
        self.title.clone().unwrap_or_else(|| {
            dir.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Spark".into())
        })
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let table: toml::Table = text.parse().map_err(|e: toml::de::Error| {
            let line = e.span().map(|s| text[..s.start.min(text.len())].lines().count().max(1));
            match line {
                Some(l) => format!("line {l}: {}", e.message()),
                None => e.message().to_string(),
            }
        })?;
        let mut m = Self::default();
        for (key, val) in &table {
            let num = |v: &toml::Value| {
                let x = match v {
                    toml::Value::Integer(i) => *i as f64,
                    toml::Value::Float(f) => *f,
                    _ => f64::NAN,
                };
                if x >= 1.0 && x.fract() == 0.0 && x <= f64::from(MAX_SIZE) {
                    Ok(x as u32)
                } else {
                    Err(format!("{key} must be a whole number from 1 to {MAX_SIZE}"))
                }
            };
            let boolean = |v: &toml::Value| v.as_bool().ok_or_else(|| format!("{key} must be true or false"));
            let string = |v: &toml::Value| v.as_str().map(str::to_string).ok_or_else(|| format!("{key} must be a \"string\""));
            match key.as_str() {
                "title" | "name" => m.title = Some(string(val)?),
                "width" => m.width = num(val)?,
                "height" => m.height = num(val)?,
                "fullscreen" => m.fullscreen = boolean(val)?,
                "vsync" => m.vsync = boolean(val)?,
                "icon" => m.icon = Some(string(val)?),
                "show_fps" => m.show_fps = Some(boolean(val)?),
                "splash" => m.splash = boolean(val)?,
                "save_name" => m.save_name = Some(string(val)?),
                "build_name" => m.build_name = Some(string(val)?),
                "spark" => {
                    let v = string(val)?;
                    if parse_version(&v).is_none() {
                        return Err(format!("spark must be a version like \"1.0\" or \"1.0.2\", got \"{v}\""));
                    }
                    m.spark = Some(v);
                }
                "registry" => {
                    let v = string(val)?;
                    if v.trim().is_empty() {
                        return Err("registry must be a non-empty URL or folder".into());
                    }
                    m.registry = Some(v);
                }
                "exclude" => {
                    let bad = || "exclude must be a list of strings like [\"tools\", \"notes.txt\"]".to_string();
                    let list = val.as_array().ok_or_else(bad)?;
                    m.exclude = list.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(bad)).collect::<Result<_, _>>()?;
                }
                "http_hosts" => {
                    let bad = || "http_hosts must be a list of exact DNS names like [\"api.example.com\"]".to_string();
                    let hosts = val.as_array().ok_or_else(bad)?;
                    for host in hosts {
                        let host = host.as_str().ok_or_else(bad)?;
                        if host.len() > 253
                            || !host.contains('.')
                            || host.split('.').any(|label| {
                                label.is_empty()
                                    || label.len() > 63
                                    || label.starts_with('-')
                                    || label.ends_with('-')
                                    || !label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                            })
                            || host.parse::<std::net::IpAddr>().is_ok()
                        {
                            return Err(bad());
                        }
                        m.http_hosts.push(host.to_ascii_lowercase());
                    }
                    m.http_hosts.sort();
                    m.http_hosts.dedup();
                }
                "asset_memory_limit_kib" => {
                    let limit = val
                        .as_integer()
                        .filter(|value| (1..=1048576).contains(value))
                        .ok_or("asset_memory_limit_kib must be an integer from 1 to 1048576")?;
                    m.asset_memory_limit_kib = Some(limit as u64);
                }
                // Checked here so a typo is found by every command that reads game.toml; used by `packages`.
                "dependencies" => {
                    crate::packages::dependencies_of(&table)?;
                }
                _ if val.is_table() => {
                    return Err(format!(
                        "[{key}]: game.toml has no sections other than [dependencies]; write the keys at the top (allowed: {KEYS})"
                    ));
                }
                _ => return Err(format!("unknown key '{key}' (allowed: {KEYS})")),
            }
        }
        Ok(m)
    }
    /// A warning when the game was made for an incompatible engine version (`engine` = this engine, "1.0.0").
    /// Compatible = same major version, or for 0.x the same minor version, and not older than the game wants.
    pub fn version_warning(&self, engine: &str) -> Option<String> {
        let want_s = self.spark.as_deref()?;
        let want = parse_version(want_s)?;
        let have = parse_version(engine)?;
        let same_line = if want.0 == 0 { have.0 == 0 && have.1 == want.1 } else { have.0 == want.0 };
        if same_line && have >= want {
            return None;
        }
        let fix = if have < want {
            "install a newer Spark release manually".to_string()
        } else {
            format!(
                "back up the game and compare existing definitions with `spark api compat docs/spark.d.luau` before \
                 `spark docs .`, adapt and check the game, then set spark = \"{}.{}\" in game.toml",
                have.0, have.1
            )
        };
        Some(format!("this game is made for Spark {want_s}, this is Spark {engine}: the API may differ ({fix})"))
    }
}

/// "0.1" / "0.1.2" / "1" -> (major, minor, patch).
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.trim().trim_start_matches('v').split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next().map_or(Some(0), |p| p.parse().ok())?;
    let patch = it.next().map_or(Some(0), |p| p.parse().ok())?;
    if it.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Add only the paths explicitly checked by the author. Insert before the
/// existing values so even an inline comment on the *last* item stays there.
/// The original order, comments, unknown formatting and dependencies survive.
pub fn with_added_exclusions(source: &str, paths: &[&str]) -> Result<String, String> {
    use toml_edit::{Array, DocumentMut, Item, Value};
    if paths.is_empty() {
        return Ok(source.to_owned());
    }
    let mut expected = Manifest::parse(source)?;
    let mut added = Vec::new();
    for &path in paths {
        if !path.is_empty() && !expected.exclude.iter().any(|p| p == path) && !added.contains(&path) {
            added.push(path);
        }
    }
    if added.is_empty() {
        return Ok(source.to_owned());
    }
    let mut doc = source.parse::<DocumentMut>().map_err(|e| e.to_string())?;
    if !doc.contains_key("exclude") {
        doc["exclude"] = Item::Value(Value::Array(Array::new()));
    }
    let entries = doc.get_mut("exclude").and_then(Item::as_array_mut).ok_or("exclude must be an array")?;
    let multiline = entries.to_string().contains('\n');
    for (index, path) in added.into_iter().enumerate() {
        let prefix = if multiline {
            "\n  "
        } else if index == 0 {
            ""
        } else {
            " "
        };
        entries.insert_formatted(index, Value::from(path).decorated(prefix, ""));
        expected.exclude.insert(index, path.to_owned());
    }
    let mut result = doc.to_string();
    if source.contains("\r\n") {
        result = result.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if Manifest::parse(&result)? != expected {
        return Err("only the chosen export exclusions may change".into());
    }
    Ok(result)
}

/// Commit only the desktop window fields exposed by the Project Settings form.
/// Do not regenerate the manifest from its parsed values: doing so loses
/// dependency declarations, comments, ordering and the legacy "name" spelling.
pub fn with_window_settings(source: &str, next: &Manifest) -> Result<String, String> {
    use toml_edit::{DocumentMut, Item, Value};

    fn set(doc: &mut DocumentMut, key: &str, mut value: Value) {
        if let Some(previous) = doc.get(key).and_then(Item::as_value) {
            *value.decor_mut() = previous.decor().clone();
        }
        doc[key] = Item::Value(value);
    }

    let before = Manifest::parse(source)?;
    if before == *next {
        return Ok(source.to_owned());
    }
    let mut doc = source.parse::<DocumentMut>().map_err(|error| error.to_string())?;
    if next.title != before.title {
        if doc.contains_key("name") && doc.contains_key("title") {
            return Err("Both 'title' and 'name' are set. Keep only one in game.toml before renaming the game.".into());
        }
        let title = next.title.as_deref().filter(|title| !title.trim().is_empty()).ok_or("title must not be empty")?;
        let key = if doc.contains_key("name") { "name" } else { "title" };
        set(&mut doc, key, Value::from(title));
    }
    for (key, old, new) in [("width", before.width, next.width), ("height", before.height, next.height)] {
        if old != new {
            set(&mut doc, key, Value::from(i64::from(new)));
        }
    }
    for (key, old, new) in
        [("fullscreen", before.fullscreen, next.fullscreen), ("vsync", before.vsync, next.vsync), ("splash", before.splash, next.splash)]
    {
        if old != new {
            set(&mut doc, key, Value::from(new));
        }
    }
    if before.show_fps != next.show_fps {
        set(&mut doc, "show_fps", Value::from(next.show_fps.ok_or("show_fps must be true or false")?));
    }
    let mut result = doc.to_string();
    if source.contains("\r\n") {
        result = result.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    Manifest::parse(&result)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_changes_keep_comments_aliases_and_dependencies() {
        let input = "# display\r\nname  = 'Game' # legacy\r\nwidth = 1024 # px\r\n\r\n[dependencies]\r\n# local packages\r\n";
        let mut next = Manifest::parse(input).unwrap();
        next.width = 1366;
        next.title = Some("Игра".into());
        next.vsync = false;
        let result = with_window_settings(input, &next).unwrap();
        assert_eq!(Manifest::parse(&result).unwrap(), next);
        assert!(result.contains("name  = \"Игра\" # legacy\r\n"));
        assert!(result.contains("width = 1366 # px\r\n"));
        assert!(result.ends_with("[dependencies]\r\n# local packages\r\n"));
        assert!(!result.contains("title ="));
        assert!(!result.contains("height ="));
        next.height = MAX_SIZE + 1;
        assert!(with_window_settings(input, &next).is_err());
    }
    #[test]
    fn parses_manifest() {
        let m = Manifest::parse(
            "# my game\ntitle = \"Ночь # 1\"  # comment\nwidth = 1600\nheight=900\nfullscreen = true\nsplash = true\nicon = 'icon.png'\nexclude = [\"tools\", \"a b\"]\n",
        )
        .unwrap();
        assert_eq!(m.title.as_deref(), Some("Ночь # 1"));
        assert_eq!((m.width, m.height), (1600, 900));
        assert!(m.fullscreen && m.vsync && m.splash);
        assert!(!Manifest::default().splash);
        assert_eq!(m.icon.as_deref(), Some("icon.png"));
        assert_eq!(m.exclude, vec!["tools".to_string(), "a b".to_string()]);
    }

    #[test]
    fn rejects_unknown_keys() {
        let e = Manifest::parse("titel = \"x\"").unwrap_err();
        assert!(e.contains("unknown key 'titel'"), "{e}");
        assert!(e.contains("http_hosts") && e.contains("asset_memory_limit_kib"), "{e}");
        assert!(Manifest::parse("width = \"big\"").is_err());
        assert!(Manifest::parse("spark = \"latest\"").is_err());
    }

    #[test]
    fn asset_budget_is_optional_and_validated_before_converting_to_bytes() {
        let parse = |kib: &str| Manifest::parse(&format!("asset_memory_limit_kib = {kib}"));
        assert_eq!(Manifest::default().asset_memory_limit_bytes(), None);
        assert_eq!(parse("1").unwrap().asset_memory_limit_bytes(), Some(1024));
        assert_eq!(parse("1048576").unwrap().asset_memory_limit_bytes(), Some(1 << 30));
        for invalid in ["0", "-1", "1.5", "1048577"] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn engine_version_check() {
        let game = |v: &str| Manifest::parse(&format!("spark = \"{v}\"")).unwrap();
        assert_eq!(Manifest::default().version_warning("0.1.0"), None);
        assert_eq!(game("0.1").version_warning("0.1.0"), None);
        assert_eq!(game("0.1").version_warning("0.1.7"), None);
        assert_eq!(game("0.1.2").version_warning("0.1.3"), None);
        assert!(game("0.1.2").version_warning("0.1.1").unwrap().contains("install a newer Spark release"));
        assert!(game("0.1").version_warning("0.2.0").unwrap().contains("spark = \"0.2\""));
        assert!(game("0.2").version_warning("0.1.0").is_some());
        assert_eq!(game("1.2").version_warning("1.4.0"), None);
        assert!(game("1.2").version_warning("2.0.0").is_some());
    }

    #[test]
    fn real_toml_with_its_mistakes_reported() {
        // A multi-line list and a comma inside a quoted item.
        let m = Manifest::parse("exclude = [\n  \"a, b\",\n  \"c\",\n]\n").unwrap();
        assert_eq!(m.exclude, vec!["a, b".to_string(), "c".to_string()]);
        let e = Manifest::parse("title = \"x\"\n[window]\nwidth = 10\n").unwrap_err();
        assert!(e.contains("no sections"), "{e}");
        let e = Manifest::parse("width = 1e300").unwrap_err();
        assert!(e.contains("16384"), "{e}");
        assert!(Manifest::parse("width = 0").is_err());
        let e = Manifest::parse("title = \"x\"\nwidth = = 3\n").unwrap_err();
        assert!(e.starts_with("line 2"), "{e}");
    }
}

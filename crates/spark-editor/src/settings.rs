//! Editor settings and recent projects: `<config dir>/Spark/editor.toml`
//! (Windows: `%APPDATA%\Spark\editor.toml`, Linux: `~/.config/Spark/editor.toml`, macOS: `~/Library/Application Support/Spark`).

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use engine::file_tx::{self, Revision, SaveError};
use serde::{Deserialize, Serialize};

use crate::i18n::{Lang, t};

const MAX_RECENT: usize = 30;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// `None` = follow the OS language.
    pub language: Option<Lang>,
    pub ui_scale: f32,
    pub editor_font_size: f32,
    /// Explicit `spark` executable (`None` = auto-detect).
    pub spark_path: Option<PathBuf>,
    /// Save files automatically when the editor loses focus / before running the game.
    pub save_before_run: bool,
    /// Run `spark check` after every save.
    pub check_on_save: bool,
    pub show_hidden_files: bool,
    /// Where "New project" puts games by default.
    pub projects_dir: Option<PathBuf>,
    pub recent: Vec<RecentProject>,
    /// Decode profiles separately, on demand. A newer or broken profile must not invalidate editor.toml.
    #[serde(skip_serializing_if = "toml::Table::is_empty")]
    pub layout_profiles: toml::Table,
    /// The assistant's OpenAI-compatible endpoint (URL, model, name of the key variable; never the key). `None` = the
    /// default (TokenRouter, or `SPARK_AI_BASE_URL` / `SPARK_AI_MODEL`).
    pub ai_endpoint: Option<crate::ai::openai::Endpoint>,
    /// Retain new fields when opening a newer editor's local configuration.
    #[serde(flatten)]
    pub unrecognized: toml::Table,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            ui_scale: 1.0,
            editor_font_size: 14.0,
            spark_path: None,
            save_before_run: true,
            check_on_save: false,
            show_hidden_files: false,
            projects_dir: None,
            recent: Vec::new(),
            layout_profiles: toml::Table::new(),
            ai_endpoint: None,
            unrecognized: toml::Table::new(),
        }
    }
}

/// Only preferences for the standard splits. Runtime objects, tabs and absolute desktop coordinates are not serialized.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceLayout {
    /// Logical points. Zero means responsive sizing, not a closed panel.
    pub drawer_height: u16,
    pub sidebar_width: u16,
    /// Retained for old profiles with a vertically split right sidebar.
    pub hierarchy_share: u16,
    /// Preferred width of the full-height hierarchy, in logical points.
    pub hierarchy_width: u16,
    pub folded: bool,
    pub tree_view: bool,
    pub hide_folders: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardSize {
    Compact,
    Large,
    #[default]
    #[serde(other)]
    Regular,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderView {
    List,
    Cards,
    #[default]
    #[serde(other)]
    Auto,
}

/// Paths here are portable project keys, never native absolute paths. Restoring
/// a shortcut does not open a document; the Project index must also confirm it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserPreferences {
    pub card_size: CardSize,
    pub folder_view: FolderView,
    pub single_click: bool,
    pub favorites: Vec<String>,
    pub recent_files: Vec<String>,
}

impl BrowserPreferences {
    pub const MAX_FAVORITES: usize = 64;
    pub const MAX_FILES: usize = 12;

    pub fn sanitize(&mut self) {
        for (paths, limit) in [(&mut self.favorites, Self::MAX_FAVORITES), (&mut self.recent_files, Self::MAX_FILES)] {
            let mut seen = std::collections::HashSet::new();
            paths.retain(|key| {
                seen.len() < limit
                    && key.len() <= 1024
                    && !key.chars().any(|ch| ch.is_control() || matches!(ch, '*' | '?' | '"' | '<' | '>' | '|'))
                    && engine::vfs::game_relative(key).is_ok_and(|clean| clean == *key)
                    && key.split('/').all(|part| !part.ends_with(['.', ' ']) && !engine::file_tx::is_guard_name(part))
                    && seen.insert(key.clone())
            });
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RecentProject {
    pub path: PathBuf,
    pub title: String,
    /// Unix seconds.
    pub last_opened: u64,
    /// Files open when the project was closed (restored on open), relative to the project.
    pub open_files: Vec<PathBuf>,
    pub active_file: Option<PathBuf>,
    pub layout: WorkspaceLayout,
    pub browser: BrowserPreferences,
}

impl Default for RecentProject {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            title: String::new(),
            last_opened: 0,
            open_files: Vec::new(),
            active_file: None,
            layout: WorkspaceLayout::default(),
            browser: BrowserPreferences::default(),
        }
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Settings {
    pub fn file() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("Spark").join("editor.toml"))
    }

    fn parse(text: &str) -> Result<Self, toml::de::Error> {
        let mut settings = toml::from_str::<Self>(text)?;
        settings.sanitize();
        Ok(settings)
    }

    /// Missing or invalid settings start a default session, never permission to overwrite a broken file.
    pub fn load() -> Option<Self> {
        let path = Self::file()?;
        let text = std::fs::read_to_string(&path).ok()?;
        match Self::parse(&text) {
            Ok(s) => Some(s),
            Err(e) => {
                log::warn!("{}: {e} (using defaults)", path.display());
                let _ = file_tx::save(&path.with_extension("toml.bak"), None, text.as_bytes());
                None
            }
        }
    }

    pub fn save(&self, saved: &mut Option<Self>) -> Result<(), String> {
        let path = Self::file().ok_or_else(|| t("preferences.no_config").to_owned())?;
        self.save_to(&path, saved)
    }

    fn save_to(&self, path: &Path, saved: &mut Option<Self>) -> Result<(), String> {
        let defaults = Self::default();
        let base = saved.as_ref().unwrap_or(&defaults);
        if self == base {
            return Ok(());
        }
        let bytes = file_tx::read_optional(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut disk = match bytes.as_deref() {
            Some(raw) => {
                std::str::from_utf8(raw).ok().and_then(|text| Self::parse(text).ok()).ok_or_else(|| t("preferences.invalid").to_owned())?
            }
            None if saved.is_none() => Self::default(),
            None => return Err(t("preferences.stale").into()),
        };
        self.merge_into(base, &mut disk)?;
        let text = toml::to_string_pretty(&disk).map_err(|e| e.to_string())?;
        file_tx::save(path, bytes.as_deref().map(Revision::of), text.as_bytes()).map_err(|e| match e {
            SaveError::Conflict { .. } => t("preferences.stale").to_owned(),
            other => other.to_string(),
        })?;
        // Keep the baseline local too: a remote change must not look like the user's next edit.
        *saved = Some(self.clone());
        Ok(())
    }

    /// Preferences, opening a game, remembering tabs and quitting all share editor.toml.
    /// Apply only this window's edits; reject a collision before committing any of them.
    fn merge_into(&self, base: &Self, disk: &mut Self) -> Result<(), String> {
        fn update<T: Clone + PartialEq>(old: &T, new: &T, current: &mut T) -> Result<(), String> {
            if old != new && current != new {
                if current != old {
                    return Err(t("preferences.stale").into());
                }
                current.clone_from(new);
            }
            Ok(())
        }
        update(&base.language, &self.language, &mut disk.language)?;
        update(&base.ui_scale, &self.ui_scale, &mut disk.ui_scale)?;
        update(&base.editor_font_size, &self.editor_font_size, &mut disk.editor_font_size)?;
        update(&base.spark_path, &self.spark_path, &mut disk.spark_path)?;
        update(&base.save_before_run, &self.save_before_run, &mut disk.save_before_run)?;
        update(&base.check_on_save, &self.check_on_save, &mut disk.check_on_save)?;
        update(&base.show_hidden_files, &self.show_hidden_files, &mut disk.show_hidden_files)?;
        update(&base.projects_dir, &self.projects_dir, &mut disk.projects_dir)?;
        update(&base.ai_endpoint, &self.ai_endpoint, &mut disk.ai_endpoint)?;
        update(&base.unrecognized, &self.unrecognized, &mut disk.unrecognized)?;
        // Merge per name, not per catalog. Check the source of a rename too: never resurrect a
        // profile that another editor window already removed or replaced.
        let old = &base.layout_profiles;
        let new = &self.layout_profiles;
        for key in old.keys().chain(new.keys().filter(|key| !old.contains_key(*key))) {
            if old.get(key) == new.get(key) {
                continue;
            }
            if disk.layout_profiles.get(key) != old.get(key) {
                return Err(t("preferences.stale").into());
            }
            disk.layout_profiles.remove(key);
        }
        for (key, profile) in new {
            if old.get(key) != Some(profile) {
                if disk.layout_profiles.keys().any(|other| other.to_lowercase() == key.to_lowercase()) {
                    return Err(t("preferences.stale").into());
                }
                disk.layout_profiles.insert(key.clone(), profile.clone());
            }
        }
        if self.recent == base.recent || disk.recent == self.recent {
            return Ok(());
        }
        if disk.recent == base.recent {
            disk.recent.clone_from(&self.recent);
            return Ok(());
        }
        // Independent projects may both be open. A project's layout and tabs form one revision.
        for old in &base.recent {
            if self.recent(&old.path).is_none() {
                if disk.recent(&old.path).is_some_and(|entry| entry != old) {
                    return Err(t("preferences.stale").into());
                }
                disk.remove_recent(&old.path);
            }
        }
        for next in self.recent.iter().rev() {
            let old = base.recent(&next.path);
            let current = disk.recent(&next.path);
            if old == Some(next) || current == Some(next) {
                continue;
            }
            let merged = if current != old {
                // Keep the existing project revision rule for tabs/layout, but browser
                // preferences may change independently. Never silently union two edits
                // to one favorites list: a removed pin would return on the next launch.
                let Some((old, current)) = old.zip(current) else { return Err(t("preferences.stale").into()) };
                let mut ours = next.clone();
                let mut merged = current.clone();
                ours.browser.clone_from(&old.browser);
                merged.browser.clone_from(&old.browser);
                update(old, &ours, &mut merged)?;
                merged.browser.clone_from(&current.browser);
                update(&old.browser.favorites, &next.browser.favorites, &mut merged.browser.favorites)?;
                update(&old.browser.recent_files, &next.browser.recent_files, &mut merged.browser.recent_files)?;
                update(&old.browser.card_size, &next.browser.card_size, &mut merged.browser.card_size)?;
                merged
            } else {
                next.clone()
            };
            disk.remove_recent(&next.path);
            disk.recent.insert(0, merged);
        }
        disk.recent.sort_by_key(|project| std::cmp::Reverse(project.last_opened));
        disk.recent.truncate(MAX_RECENT);
        Ok(())
    }

    fn sanitize(&mut self) {
        self.ui_scale = self.ui_scale.clamp(0.75, 2.5);
        self.editor_font_size = self.editor_font_size.clamp(8.0, 32.0);
        self.recent.truncate(MAX_RECENT);
        for project in &mut self.recent {
            project.browser.sanitize();
        }
    }

    pub fn language(&self) -> Lang {
        self.language.unwrap_or_else(Lang::system)
    }

    /// Default parent folder for new games: the last used one, else `Documents/Spark Games`.
    pub fn projects_dir(&self) -> PathBuf {
        self.projects_dir
            .clone()
            .or_else(|| dirs::document_dir().map(|d| d.join("Spark Games")))
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn recent(&self, root: &Path) -> Option<&RecentProject> {
        self.recent.iter().find(|r| r.path == root)
    }

    /// Moves the project to the top of the recent list.
    pub fn touch_recent(&mut self, root: &Path, title: &str) {
        let mut entry = self
            .recent
            .iter()
            .position(|r| r.path == root)
            .map(|i| self.recent.remove(i))
            .unwrap_or_else(|| RecentProject { path: root.to_path_buf(), ..Default::default() });
        entry.title = title.to_string();
        entry.last_opened = now_unix();
        self.recent.insert(0, entry);
        self.recent.truncate(MAX_RECENT);
    }

    pub fn remember_files(&mut self, root: &Path, open: Vec<PathBuf>, active: Option<PathBuf>) {
        if let Some(r) = self.recent.iter_mut().find(|r| r.path == root) {
            r.open_files = open;
            r.active_file = active;
        }
    }

    pub fn remove_recent(&mut self, root: &Path) {
        self.recent.retain(|r| r.path != root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_language_matches_the_picker_until_explicitly_overridden() {
        let settings = Settings::default();
        assert_eq!(settings.language(), Lang::system());
        for language in Lang::ALL {
            assert_eq!(Settings { language: Some(language), ..Default::default() }.language(), language);
        }
    }

    #[test]
    fn opening_a_project_in_another_window_keeps_preferences_and_rejects_overlapping_edits() {
        let root = std::env::temp_dir().join(format!("spark-settings-{}-{}", std::process::id(), UNIX_EPOCH.elapsed().unwrap().as_nanos()));
        let path = root.join("editor.toml");
        let (mut a, mut b) = (None, None);
        let mut editor = Settings { ui_scale: 1.5, ..Default::default() };
        editor.touch_recent(Path::new("one"), "One");
        editor.unrecognized.insert("future".into(), toml::Value::Boolean(true));
        editor.save_to(&path, &mut a).unwrap();
        let mut hub = Settings::default();
        hub.touch_recent(Path::new("two"), "Two");
        hub.save_to(&path, &mut b).unwrap();
        editor.check_on_save = true;
        editor.save_to(&path, &mut a).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let merged = Settings::parse(&before).unwrap();
        assert_eq!(merged.ui_scale, 1.5);
        assert!(merged.check_on_save && merged.recent(Path::new("one")).is_some() && merged.recent(Path::new("two")).is_some());
        assert_eq!(merged.unrecognized, editor.unrecognized);
        hub.ui_scale = 1.25;
        assert!(hub.save_to(&path, &mut b).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn browser_settings_merge_independent_changes_but_refuse_a_conflicting_pin_list() {
        let root = crate::preview::fixtures::temp_dir("browser-merge");
        let path = root.join("editor.toml");
        let mut a = Settings::default();
        a.touch_recent(Path::new("one"), "One");
        let mut saved = None;
        a.save_to(&path, &mut saved).unwrap();
        let mut b = a.clone();
        let mut saved_b = saved.clone();
        a.recent[0].browser.favorites.push("levels/one.scene".into());
        a.save_to(&path, &mut saved).unwrap();
        b.recent[0].browser.card_size = CardSize::Large;
        b.recent[0].layout.folded = true;
        b.save_to(&path, &mut saved_b).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let merged = Settings::parse(&before).unwrap();
        assert_eq!(merged.recent[0].browser.favorites, ["levels/one.scene"]);
        assert_eq!(merged.recent[0].browser.card_size, CardSize::Large);
        assert!(merged.recent[0].layout.folded);
        b.recent[0].browser.favorites.push("levels/two.scene".into());
        assert!(b.save_to(&path, &mut saved_b).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), before);
    }

    #[test]
    fn round_trip_and_recent_order() {
        let mut s = Settings { language: Some(Lang::Ru), ..Default::default() };
        s.touch_recent(Path::new("/a"), "A");
        s.touch_recent(Path::new("/b"), "B");
        s.touch_recent(Path::new("/a"), "A2");
        assert_eq!(s.recent.len(), 2);
        assert_eq!(s.recent[0].title, "A2");
        s.remember_files(Path::new("/a"), vec![PathBuf::from("main.luau")], None);
        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back, s);
        // Old / partial files still load.
        let partial: Settings = toml::from_str("ui_scale = 1.25\n").unwrap();
        assert_eq!(partial.ui_scale, 1.25);
        assert!(partial.recent.is_empty());
    }
}

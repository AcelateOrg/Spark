//! What people read about a package before they take it: author, license, tags, page and picture. The same keys are in
//! `package.toml` and in the index.

/// Largest picture of a package in the index.
pub(crate) const PREVIEW_BYTES: u64 = 2 << 20;
/// The keys [`About::read`] understands.
pub(crate) const KEYS: [&str; 6] = ["description", "author", "license", "homepage", "tags", "preview"];
const TAGS: usize = 12;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct About {
    pub description: Option<String>,
    pub author: Option<String>,
    /// An SPDX name such as `MIT` or `CC0-1.0`, or a few words.
    pub license: Option<String>,
    /// A web page (`https://...`).
    pub homepage: Option<String>,
    pub tags: Vec<String>,
    /// A `.png` or `.jpg`: from the folder of the package in `package.toml`, from the root of the index in `index.toml`.
    pub preview: Option<String>,
}

impl About {
    pub(crate) fn read(table: &toml::Table) -> Result<Self, String> {
        let text = |key: &str| {
            let value = table.get(key).map(|v| v.as_str().map(str::trim).ok_or_else(|| format!("{key} must be a \"string\"")));
            Ok::<_, String>(value.transpose()?.filter(|v| !v.is_empty()).map(str::to_string))
        };
        let about = Self {
            description: text("description")?,
            author: text("author")?,
            license: text("license")?,
            homepage: text("homepage")?,
            tags: tags(table.get("tags"))?,
            preview: text("preview")?,
        };
        if let Some(page) = &about.homepage
            && (!page.starts_with("https://") || page.chars().any(|c| c.is_control() || c.is_whitespace()))
        {
            return Err("homepage must be an https:// address".into());
        }
        if let Some(path) = &about.preview {
            check_preview(path)?;
        }
        Ok(about)
    }

    /// Whether `word` (lowercase) is in the description, the author or a tag.
    pub fn mentions(&self, word: &str) -> bool {
        let texts = self.description.iter().chain(&self.author).chain(&self.tags);
        texts.into_iter().any(|text| text.to_lowercase().contains(word))
    }

    /// Writes the keys into a table of the index.
    pub(crate) fn write(&self, table: &mut toml_edit::Table) {
        let texts = [
            ("description", &self.description),
            ("author", &self.author),
            ("license", &self.license),
            ("homepage", &self.homepage),
            ("preview", &self.preview),
        ];
        for (key, value) in texts {
            match value {
                Some(value) => table[key] = toml_edit::value(value),
                None => drop(table.remove(key)),
            }
        }
        if self.tags.is_empty() {
            table.remove("tags");
        } else {
            table["tags"] = toml_edit::value(self.tags.iter().collect::<toml_edit::Array>());
        }
    }
}

fn tags(value: Option<&toml::Value>) -> Result<Vec<String>, String> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let list = value.as_array().ok_or("tags must be a list of words: tags = [\"ui\", \"2d\"]")?;
    if list.len() > TAGS {
        return Err(format!("at most {TAGS} tags"));
    }
    let tag = |v: &toml::Value| {
        v.as_str()
            .filter(|t| crate::packages::valid_name(t) && t.len() <= 24)
            .map(str::to_string)
            .ok_or_else(|| format!("tag {v:?}: use lowercase letters, digits and '-'"))
    };
    list.iter().map(tag).collect()
}

/// A picture inside the folder: the path comes from other people.
fn check_preview(path: &str) -> Result<(), String> {
    let inside = !path.contains(['\\', ':']) && path.split('/').all(|p| !p.is_empty() && !p.starts_with('.'));
    let picture = path.rsplit_once('.').is_some_and(|(_, e)| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg"));
    if inside && picture { Ok(()) } else { Err(format!("preview '{path}' must be a .png or .jpg inside the folder")) }
}

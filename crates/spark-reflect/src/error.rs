//! Reflection errors with a did-you-mean list for unknown names.

use std::fmt;

/// Errors carry the type, the path, the reason and a did-you-mean list (field names of that type);
/// they map 1:1 to `SparkError` codes in spark-script / spark-devtools.
#[derive(Clone, Debug, PartialEq)]
pub enum ReflectError {
    /// No field (or enum variant) with this name. `path` is the full path as written by the caller.
    UnknownField {
        ty: &'static str,
        path: String,
        suggestions: Vec<&'static str>,
    },
    WrongType {
        path: String,
        expected: &'static str,
        got: &'static str,
    },
    OutOfRange {
        path: String,
        value: f64,
        min: f64,
        max: f64,
    },
    NotFinite {
        path: String,
    },
    ReadOnly {
        path: String,
    },
    /// An enum was given in a shape that is not one: names the variants and the accepted shapes, so a caller (often a
    /// model writing JSON) gets it right on the next try. Same code as [`ReflectError::WrongType`].
    NotAnEnum {
        path: String,
        ty: &'static str,
        variants: Vec<&'static str>,
        got: &'static str,
    },
    /// A value of the right type that means nothing for this field.
    Invalid {
        path: String,
        reason: String,
    },
}

impl ReflectError {
    /// Stable machine-readable code.
    pub fn code(&self) -> &'static str {
        match self {
            ReflectError::UnknownField { .. } => "unknown_field",
            ReflectError::WrongType { .. } => "wrong_type",
            ReflectError::OutOfRange { .. } => "out_of_range",
            ReflectError::NotFinite { .. } => "not_finite",
            ReflectError::ReadOnly { .. } => "read_only",
            ReflectError::NotAnEnum { .. } => "wrong_type",
            ReflectError::Invalid { .. } => "invalid_value",
        }
    }

    /// The path the error refers to.
    pub fn path(&self) -> &str {
        match self {
            ReflectError::UnknownField { path, .. }
            | ReflectError::WrongType { path, .. }
            | ReflectError::OutOfRange { path, .. }
            | ReflectError::NotFinite { path }
            | ReflectError::ReadOnly { path }
            | ReflectError::NotAnEnum { path, .. }
            | ReflectError::Invalid { path, .. } => path,
        }
    }

    /// Prepends `prefix` to the path (used while an error bubbles up out of a nested value).
    #[must_use]
    pub fn at(mut self, prefix: &str) -> Self {
        let path = match &mut self {
            ReflectError::UnknownField { path, .. }
            | ReflectError::WrongType { path, .. }
            | ReflectError::OutOfRange { path, .. }
            | ReflectError::NotFinite { path }
            | ReflectError::ReadOnly { path }
            | ReflectError::NotAnEnum { path, .. }
            | ReflectError::Invalid { path, .. } => path,
        };
        *path = join_path(prefix, path);
        self
    }
}

fn join_path(prefix: &str, rest: &str) -> String {
    if rest.is_empty() {
        prefix.to_string()
    } else if rest.starts_with('[') {
        format!("{prefix}{rest}")
    } else {
        format!("{prefix}.{rest}")
    }
}

fn shown(path: &str) -> &str {
    if path.is_empty() { "<value>" } else { path }
}

impl fmt::Display for ReflectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReflectError::UnknownField { ty, path, suggestions } => {
                write!(f, "unknown field `{path}` on {ty}")?;
                match suggestions.as_slice() {
                    [] => Ok(()),
                    [one] => write!(f, "; did you mean `{one}`?"),
                    many => {
                        let list: Vec<String> = many.iter().map(|s| format!("`{s}`")).collect();
                        write!(f, "; did you mean {}?", list.join(" or "))
                    }
                }
            }
            ReflectError::WrongType { path, expected, got } => write!(f, "`{}`: expected {expected}, got {got}", shown(path)),
            ReflectError::OutOfRange { path, value, min, max } => write!(f, "`{}`: {value} is out of range [{min}, {max}]", shown(path)),
            ReflectError::NotFinite { path } => {
                write!(f, "`{}`: value must be a finite number", shown(path))
            }
            ReflectError::ReadOnly { path } => write!(f, "`{}` is read-only", shown(path)),
            ReflectError::Invalid { path, reason } => write!(f, "`{}`: {reason}", shown(path)),
            ReflectError::NotAnEnum { path, ty, variants, got } => {
                let first = variants.first().copied().unwrap_or("Variant");
                write!(
                    f,
                    "`{}`: expected a {ty}, got {got}: one of {} - written as \"{first}\" (no fields),                      {{\"{first}\": {{...fields}}}} or {{\"$variant\": \"{first}\", ...fields}}",
                    shown(path),
                    variants.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", ")
                )
            }
        }
    }
}

impl std::error::Error for ReflectError {}

/// Up to three names from `candidates` that are close to `name` (Levenshtein distance, case-insensitive),
/// best first. Empty when nothing is close enough.
pub fn did_you_mean<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let lname = name.to_lowercase();
    let limit = (lname.chars().count() / 3).clamp(1, 3);
    let mut scored: Vec<(usize, &'a str)> = candidates
        .into_iter()
        .filter_map(|c| {
            let d = levenshtein(&lname, &c.to_lowercase());
            (d <= limit).then_some((d, c))
        })
        .collect();
    scored.sort_by_key(|(d, _)| *d); // stable: declaration order breaks ties
    scored.into_iter().take(3).map(|(_, c)| c).collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

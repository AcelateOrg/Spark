//! Shared pure module path rules and lookup for the script loader and the exporter.
//! No dependency on a script VM: loose files, web memory and mounted players use the same VFS.

/// `packages/<name>` when `rel` is inside a vendored package.
fn package_of(rel: &str) -> Option<String> {
    let mut parts = rel.split('/');
    if parts.next() != Some("packages") {
        return None;
    }
    parts.next().map(|n| format!("packages/{n}"))
}

/// Resolve a literal module specifier relative to its owner. Keeps explicit extensions.
pub fn resolve_spec(from: &str, spec: &str) -> Result<String, String> {
    let resolved = resolve_plain(from, spec)?;
    if let Some(r) = spec.strip_prefix("@pkg/") {
        let pkg = format!("packages/{}", r.split('/').next().unwrap_or_default());
        if resolved != pkg && !resolved.starts_with(&format!("{pkg}/")) {
            return Err(format!("require(\"{spec}\"): goes outside the package folder {pkg}"));
        }
    }
    match package_of(from) {
        Some(_) if spec.starts_with("@game/") => {
            Err(format!("require(\"{spec}\"): a package cannot reach into the game that uses it (\"@game/\" is for game code)"))
        }
        Some(pkg) if !spec.starts_with("@pkg/") && !resolved.starts_with(&format!("{pkg}/")) => {
            Err(format!("require(\"{spec}\"): goes outside the package folder {pkg}"))
        }
        _ => Ok(resolved),
    }
}

fn resolve_plain(from: &str, spec: &str) -> Result<String, String> {
    let (base, rest) = if let Some(r) = spec.strip_prefix("@game/") {
        (String::new(), r)
    } else if let Some(r) = spec.strip_prefix("@pkg/") {
        let name = r.split('/').next().unwrap_or_default();
        let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !valid {
            return Err(format!("require(\"{spec}\"): a package name is lowercase letters, digits and '-' (require(\"@pkg/ui-kit\"))"));
        }
        ("packages".to_string(), r)
    } else if spec.starts_with("./") || spec.starts_with("../") {
        (from.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default(), spec)
    } else {
        let hint = spec.trim_start_matches('/').trim_end_matches(".luau");
        return Err(format!(
            "require(\"{spec}\"): a path starts with \"./\" (next to this file), \"../\" (folder up) \"@game/\" \
             (the game folder) or \"@pkg/\" (a package), e.g. require(\"./{hint}\")"
        ));
    };
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for p in rest.split(['/', '\\']) {
        match p {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!("require(\"{spec}\"): goes above the game folder"));
                }
            }
            p if p.contains([':', '\0']) => {
                return Err(format!("require(\"{spec}\"): drive letters and ':' are not allowed; modules live in the game folder"));
            }
            p => parts.push(p),
        }
    }
    if parts.is_empty() {
        return Err(format!("require(\"{spec}\"): needs a file name"));
    }
    Ok(parts.join("/"))
}

/// Resolve in VM order: explicit file, or .luau then .lua then the folder's init.luau.
pub fn find_file(root: &std::path::Path, rel: &str) -> Result<String, Vec<String>> {
    let candidates: Vec<String> = if rel.ends_with(".luau") || rel.ends_with(".lua") {
        vec![rel.to_string()]
    } else {
        vec![format!("{rel}.luau"), format!("{rel}.lua"), format!("{rel}/init.luau")]
    };
    for c in &candidates {
        if super::is_file(&root.join(c)) {
            return Ok(c.clone());
        }
    }
    Err(candidates)
}

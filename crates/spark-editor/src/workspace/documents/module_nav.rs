//! Follow the starter game's explicit local imports. This is intentionally not
//! a type checker: don't execute scripts, search by basename, or guess a path.

use std::path::{Path, PathBuf};

use eframe::egui::text::CCursorRange;
use engine::file_tx::Revision;
use engine::vfs::module::{find_file, resolve_spec};

use super::{Document, Documents, index::Index, navigation::byte_at};
use crate::syntax::{self, Lang};

pub(super) struct Visit {
    source: PathBuf,
    target: PathBuf,
    caret: CCursorRange,
    revision: Revision,
}

fn name(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn binding(line: &str) -> Option<(&str, &str)> {
    let (alias, rhs) = line.strip_prefix("local ")?.split_once('=')?;
    let literal = rhs.trim_start().strip_prefix("require")?.trim_start().strip_prefix('(')?.trim_start();
    let quote = literal.chars().next().filter(|&q| matches!(q, '\'' | '"'))?;
    let (spec, tail) = literal[1..].split_once(quote)?;
    let tail = tail.trim_start().strip_prefix(')')?.trim_start().trim_start_matches(';').trim_start();
    if !(tail.is_empty() || tail.starts_with("--"))
        || !(spec.starts_with("./") || spec.starts_with("../"))
        || spec.contains('\\')
        || spec.chars().any(char::is_control)
    {
        return None;
    }
    Some((alias.trim(), spec))
}

/// Accept only a direct field of one unambiguous import in the file header.
/// A second bare use of the receiver could bind a different local or parameter.
fn imported<'a>(index: &Index, text: &'a str, at: usize) -> Option<(&'a str, &'a str)> {
    let word = index.word(text, at)?;
    let (receiver, member) = word.split_once('.')?;
    if receiver.is_empty()
        || member.is_empty()
        || !receiver.chars().all(name)
        || !member.chars().all(name)
        || index.symbols.iter().any(|s| s.name == word)
    {
        return None;
    }
    let mut offset = 0;
    for row in text[..at].split_inclusive('\n') {
        let start = offset;
        offset += row.len();
        if row.trim().is_empty() || !index.in_code(start + row.len() - row.trim_start().len()) {
            continue;
        }
        let (alias, spec) = binding(row)?;
        if alias == "require" {
            return None;
        }
        if alias != receiver {
            continue;
        }
        let origin = start + row.len() - row.strip_prefix("local ")?.trim_start().len();
        for (i, _) in text.match_indices(receiver) {
            let tail = &text[i + receiver.len()..];
            if i == origin || !index.in_code(i) || text[..i].ends_with(name) || tail.starts_with(name) {
                continue;
            }
            let field = tail.strip_prefix('.')?;
            if field.strip_prefix(member).is_some_and(|s| s.trim_start().starts_with('=')) {
                return None;
            }
        }
        return Some((spec, member));
    }
    None
}

/// Permit different local and exported names, e.g. local World = require(...)
/// calling World.build when the file declares Level.build and returns Level.
fn exported(text: &str, member: &str) -> Option<u32> {
    let text = text.trim_end();
    let line = text.rsplit('\n').next()?;
    let table = line.strip_prefix("return ")?.trim_end_matches(';').trim();
    if table.is_empty() || table.len() > 256 || !table.chars().all(name) {
        return None;
    }
    let index = Index::build(text, Lang::Luau, &syntax::highlight(Lang::Luau, text), false);
    if !index.in_code(text.len() - line.len()) {
        return None;
    }
    let qualified = format!("{table}.{member}");
    let definition = index.definition(&qualified)?;
    let mut declared = false;
    let mut start = 0;
    for (row, line) in text.split_inclusive('\n').enumerate() {
        let first = start + line.len() - line.trim_start().len();
        start += line.len();
        let Some((lhs, rhs)) = line.split_once('=') else { continue };
        if !index.in_code(first) {
            continue;
        }
        let lhs = lhs.trim();
        if lhs.strip_prefix("local ").is_some_and(|s| s.trim() == table) {
            if declared || !rhs.trim_start().starts_with('{') || (row + 1) as u32 >= definition {
                return None;
            }
            declared = true;
        } else if lhs == table || (lhs == qualified && (row + 1) as u32 != definition) {
            return None;
        }
    }
    declared.then_some(definition)
}

/// Never turn a module alias into a second editor for the same file, or
/// a route through a symlink outside this project.
fn local_file(root: &Path, path: &Path) -> Option<()> {
    let relative = path.strip_prefix(root).ok()?;
    let canonical = root.canonicalize().ok()?.join(relative);
    (path.canonicalize().ok()? == canonical && canonical.is_file() && Lang::from_path(path) == Lang::Luau).then_some(())
}

impl Documents {
    pub(super) fn forget_visits(&mut self, path: &Path) {
        self.visits.retain(|v| !v.source.starts_with(path) && !v.target.starts_with(path));
    }

    pub(in crate::workspace) fn can_return(&self, path: &Path) -> bool {
        self.visits.last().is_some_and(|v| v.target == path)
    }

    pub(in crate::workspace) fn visit_module(&mut self, root: &Path, path: &Path, caret: Option<CCursorRange>) -> Option<(PathBuf, u32)> {
        local_file(root, path)?;
        let Some(caret) = caret else {
            if !self.can_return(path) {
                return None;
            }
            let visit = self.visits.pop()?;
            local_file(root, &visit.source)?;
            let doc = self.get_mut(&visit.source)?;
            if Revision::of(doc.text.as_bytes()) != visit.revision {
                return None;
            }
            doc.navigation.selection = Some(visit.caret);
            return Some((visit.source, doc.cursor.0.max(1) as u32));
        };
        let source = self.get(path)?;
        if source.highlight.as_ref()?.1.text() != source.text {
            return None;
        }
        let at = byte_at(&source.text, caret.primary.index.0);
        let (spec, member) = imported(&source.navigation.index, &source.text, at)?;
        let from = path.strip_prefix(root).ok()?.to_str()?.replace('\\', "/");
        let target = root.join(find_file(root, &resolve_spec(&from, spec).ok()?).ok()?);
        if target == path {
            return None;
        }
        local_file(root, &target)?;
        // Read a closed file only once. Don't create a tab or history entry on
        // a missing definition, and never replace edits in an existing tab.
        let loaded = if self.docs.contains_key(&target) { None } else { Some(Document::load(&target).ok()?) };
        let document = loaded.as_ref().or_else(|| self.get(&target))?;
        let line = exported(&document.text, member)?;
        let visit = Visit { source: path.into(), target: target.clone(), caret, revision: Revision::of(source.text.as_bytes()) };
        if let Some(doc) = loaded {
            self.docs.insert(target.clone(), doc);
        }
        if self.visits.len() == 32 {
            self.visits.remove(0);
        }
        self.visits.push(visit);
        Some((target, line))
    }
}

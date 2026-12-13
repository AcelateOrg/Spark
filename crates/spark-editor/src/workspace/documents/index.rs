//! The same token stream drives syntax color, file outline, scene references
//! and local navigation. Byte offsets are never passed directly to TextEdit.

use super::api;
use crate::syntax::{Lang, Span, Token};
use std::{collections::BTreeMap, ops::Range};

pub(super) struct Symbol {
    pub name: String,
    pub label: String,
    pub line: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Object,
    Scene,
    Prefab,
}

pub(super) struct Link {
    pub kind: Kind,
    pub name: String,
    pub line: u32,
}

#[derive(Default)]
pub(super) struct Index {
    pub symbols: Vec<Symbol>,
    pub links: Vec<Link>,
    pub calls: BTreeMap<&'static str, u32>,
    // String and comment spans, sorted in source order.
    ignored: Vec<Range<usize>>,
    // The editor never wraps code. Hover resolves row/column without scanning
    // all text before the visible viewport every time the pointer moves.
    lines: Vec<usize>,
}

fn ident(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn qualified(c: char) -> bool {
    ident(c) || matches!(c, '.' | ':')
}

fn prefix(text: &str) -> &str {
    let start = text.char_indices().rev().find(|&(_, c)| !qualified(c)).map_or(0, |(i, c)| i + c.len_utf8());
    &text[start..]
}

fn declaration(text: &str, span: &Range<usize>, lang: Lang, line: u32) -> Option<Symbol> {
    let rest = text[span.end..].trim_start_matches([' ', '\t']);
    let mut name = &rest[..rest.find(|c| !qualified(c)).unwrap_or(rest.len())];
    let params = rest[name.len()..].trim_start();
    if name.is_empty() && lang == Lang::Luau {
        let before = text[..span.start].trim_end().strip_suffix('=')?.trim_end();
        name = prefix(before);
    }
    if name.is_empty() || name.len() > 256 {
        return None;
    }
    let mut label = name.to_owned();
    if let Some(after) = params.strip_prefix('(') {
        let mut depth = 1;
        let mut complete = false;
        for (i, c) in after.char_indices().take(180) {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                let args = after[..i].split_whitespace().collect::<Vec<_>>().join(" ");
                label.push_str(&format!("({args})"));
                complete = true;
                break;
            }
        }
        if !complete {
            label.push_str("(…)");
        }
    }
    Some(Symbol { name: name.into(), label, line })
}

/// Only literal lookups, never evaluate a user's script to populate a panel.
fn link(text: &str, span: &Range<usize>, line: u32) -> Option<Link> {
    let before = text[..span.start].trim_end().strip_suffix('(')?.trim_end();
    let after = text[span.end..].trim_start();
    let kind = match prefix(before) {
        // A literal :find target can be searched by name in the open scene.
        // Do not infer the receiver's type or resolve it to a runtime instance.
        lookup if (lookup == "find" || lookup.ends_with(":find")) && after.starts_with(')') => Kind::Object,
        "scene.load" if after.starts_with([')', ',']) => Kind::Scene,
        "spawn" if after.starts_with([')', ',']) => Kind::Prefab,
        _ => return None,
    };
    let literal = &text[span.clone()];
    let quote = literal.chars().next()?;
    if !matches!(quote, '"' | '\'') || literal.len() > 1024 {
        return None;
    }
    let name = literal.strip_prefix(quote)?.strip_suffix(quote)?;
    if name.is_empty() || name.contains(['\\', quote]) || name.chars().any(char::is_control) {
        return None;
    }
    if kind == Kind::Prefab && std::path::Path::new(name).extension().is_none_or(|ext| !ext.eq_ignore_ascii_case("prefab")) {
        return None;
    }
    Some(Link { kind, name: name.to_owned(), line })
}

impl Index {
    pub fn build(text: &str, lang: Lang, spans: &[Span]) -> Self {
        let mut index = Self::default();
        let mut line = 1;
        if lang == Lang::Plain {
            return index;
        }
        index.lines.push(0);
        index.lines.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        for (span, token) in spans {
            while index.lines.get(line as usize).is_some_and(|&offset| offset <= span.start) {
                line += 1;
            }
            let source = &text[span.clone()];
            match token {
                Token::Comment | Token::String => {
                    index.ignored.push(span.clone());
                    if *token == Token::String
                        && lang == Lang::Luau
                        && let Some(link) = link(text, span, line)
                    {
                        index.links.push(link);
                    }
                }
                Token::Keyword if matches!((lang, source), (Lang::Luau, "function") | (Lang::Wgsl, "fn")) => {
                    if let Some(symbol) = declaration(text, span, lang, line) {
                        index.symbols.push(symbol);
                    }
                }
                Token::Heading if matches!(lang, Lang::Toml | Lang::Markdown) => {
                    for (offset, row) in source.lines().enumerate() {
                        let title = row.trim().trim_start_matches('#').trim();
                        if !title.is_empty() {
                            let label = title.chars().take(160).collect::<String>();
                            index.symbols.push(Symbol { name: label.clone(), label, line: line + offset as u32 });
                        }
                    }
                }
                Token::Builtin | Token::Function if lang == Lang::Luau => {
                    if text[span.end..].starts_with(['.', ':']) {
                        continue; // Only the member, not the namespace as well.
                    }
                    let word = prefix(&text[..span.end]);
                    // The scanner also colors a named definition as a function.
                    if index.symbols.last().is_some_and(|s| s.line == line && s.name == word) {
                        continue;
                    }
                    if let Some((name, _)) = api::catalog().get_key_value(&api::canonical(word)) {
                        index.calls.entry(name.as_str()).or_insert(line);
                    }
                }
                _ => {}
            }
        }
        index
    }

    pub fn word_at<'a>(&self, text: &'a str, row: usize, column: usize) -> Option<&'a str> {
        let start = *self.lines.get(row)?;
        let end = self.lines.get(row + 1).map_or(text.len(), |offset| offset - 1);
        let byte = start + super::navigation::byte_at(text.get(start..end)?, column);
        self.word(text, byte)
    }

    pub(super) fn in_code(&self, byte: usize) -> bool {
        let i = self.ignored.partition_point(|range| range.end <= byte);
        self.ignored.get(i).is_none_or(|range| !range.contains(&byte))
    }

    /// Qualified source name at the caret or immediately to its left.
    pub fn word<'a>(&self, text: &'a str, byte: usize) -> Option<&'a str> {
        let left = prefix(text.get(..byte)?);
        let right = &text[byte..];
        let end = right.find(|c| !qualified(c)).unwrap_or(right.len());
        let start = byte - left.len();
        let name = text[start..byte + end].trim_matches(['.', ':']);
        (!name.is_empty() && name.len() <= 256 && self.in_code(start)).then_some(name)
    }

    pub fn definition(&self, name: &str) -> Option<u32> {
        let mut definitions = self.symbols.iter().filter(|s| s.name == name);
        let first = definitions.next()?.line;
        definitions.next().is_none().then_some(first)
    }

    pub fn occurrences(&self, text: &str, name: &str) -> Vec<u32> {
        let mut hits = Vec::new();
        if name.is_empty() {
            return hits;
        }
        let mut prev = 0;
        let mut line = 1;
        for (offset, _) in text.match_indices(name) {
            if !self.in_code(offset) || text[..offset].ends_with(qualified) || text[offset + name.len()..].starts_with(qualified) {
                continue;
            }
            line += text[prev..offset].matches('\n').count() as u32;
            prev = offset;
            if hits.last() != Some(&line) {
                hits.push(line);
            }
        }
        hits
    }

    /// Return the suffix to replace and matching shipped names, not an
    /// inferred type for an unknown receiver.
    pub fn completions<'a>(&self, text: &'a str, byte: usize) -> Option<(Range<usize>, &'a str)> {
        let left = prefix(text.get(..byte)?);
        let start = byte - left.len();
        if left.is_empty() || !self.in_code(start) || left.len() > 256 {
            return None;
        }
        let suffix = &text[byte..];
        let rest = suffix.find(|c| !ident(c)).unwrap_or(suffix.len());
        let stem = left.rfind(['.', ':']).map_or(0, |i| i + 1);
        Some((start + stem..byte + rest, left))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::highlight;

    #[test]
    fn scenes_example_links_point_to_each_literal_call_site() {
        let source = r##"local door = spawn("prefabs/door.prefab", { name = "Door B" })
door:find("Leaf").color = "#000"
spawn("models/door.glb")
string.find("Leaf", "ea")"##;
        let index = Index::build(source, Lang::Luau, &highlight(Lang::Luau, source));
        let links = index.links.iter().map(|link| (link.kind, link.name.as_str(), link.line)).collect::<Vec<_>>();
        assert_eq!(links, vec![(Kind::Prefab, "prefabs/door.prefab", 1), (Kind::Object, "Leaf", 2)]);
    }

    #[test]
    fn symbols_and_references_are_source_locations_not_guesses() {
        let source = "-- find('Ghost')\nlocal x = \"find('Ghost')\"\nlocal function render(dt) end\nlocal init = function() end\nscene.load('scenes/main.scene', {})\nlocal a = find('Башня')\nfind('Part' .. id)\nstring.find('abc')\nrender(1)\n-- render(2)\nmyrender(0)\n";
        let index = Index::build(source, Lang::Luau, &highlight(Lang::Luau, source));
        assert_eq!(index.symbols[0].label, "render(dt)");
        assert_eq!(index.definition("init"), Some(4));
        assert_eq!(index.occurrences(source, "render"), vec![3, 9]);
        assert_eq!(index.links.len(), 2);
        assert_eq!(index.links[0].kind, Kind::Scene);
        assert_eq!(index.links[1].name, "Башня");
        assert_eq!(index.links[1].line, 6);
        assert_eq!(index.word_at(source, 5, 11), Some("find"));
        assert_eq!(index.word_at(source, 5, 18), None);
        assert_eq!(index.calls.get("scene.load"), Some(&5));
        assert_eq!(index.calls.get("find"), Some(&6));
    }
}

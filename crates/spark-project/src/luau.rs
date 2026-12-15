//! The Luau source fragments that aren't ordinary code. Both lint and project asset tools need to
//! recognize the same comments and quotes, without loading a VM or guessing positions after UTF-8 text.

use std::ops::Range;

pub enum Kind {
    Comment,
    /// Long brackets can contain whole example scripts. Don't treat their contents as executable code.
    LongString,
    Quoted(String),
}

pub struct Fragment {
    pub kind: Kind,
    /// Byte positions in the original UTF-8 source, including the delimiters.
    pub range: Range<usize>,
    /// One-based line number and zero-based byte offset within that line.
    pub line: u32,
    pub offset: usize,
}

/// Skip a paired long bracket with matching numbers of equals signs. An unclosed bracket consumes
/// the rest of the input: a half-written editor buffer is never a reason to index its commented code.
fn long_end(bytes: &[u8], at: usize) -> Option<usize> {
    if bytes.get(at) != Some(&b'[') {
        return None;
    }
    let equals = bytes[at + 1..].iter().take_while(|&&b| b == b'=').count();
    if bytes.get(at + 1 + equals) != Some(&b'[') {
        return None;
    }
    let mut i = at + 2 + equals;
    while i < bytes.len() {
        if bytes[i] == b']' {
            let count = bytes[i + 1..].iter().take_while(|&&b| b == b'=').count();
            if count == equals && bytes.get(i + 1 + count) == Some(&b']') {
                return Some(i + 2 + count);
            }
            i += count;
        }
        i += 1;
    }
    Some(bytes.len())
}

fn quoted(src: &str, at: usize) -> (usize, Kind) {
    let quote = src.as_bytes()[at] as char;
    let mut chars = src[at + 1..].char_indices();
    let mut value = String::new();
    while let Some((index, ch)) = chars.next() {
        match ch {
            c if c == quote => return (at + index + 2, Kind::Quoted(value)),
            '\\' => match chars.next() {
                Some((_, '\n')) => {}
                Some((_, escaped)) => value.push(escaped),
                None => break,
            },
            other => value.push(other),
        }
    }
    // Editing an incomplete string: mask the rest, but do not infer a path from it.
    (src.len(), Kind::LongString)
}

pub fn fragments(src: &str) -> impl Iterator<Item = Fragment> + '_ {
    let bytes = src.as_bytes();
    let (mut i, mut line, mut line_start) = (0, 1, 0);
    std::iter::from_fn(move || {
        while let Some(&c) = bytes.get(i) {
            let start = i;
            let (end, kind) = match c {
                b'-' if bytes.get(i + 1) == Some(&b'-') => {
                    let end = long_end(bytes, i + 2).unwrap_or_else(|| src[i + 2..].find('\n').map_or(bytes.len(), |len| i + 2 + len));
                    (end, Kind::Comment)
                }
                b'[' => {
                    let Some(end) = long_end(bytes, i) else {
                        i += 1;
                        continue;
                    };
                    (end, Kind::LongString)
                }
                b'\'' | b'"' | b'`' => quoted(src, i),
                _ => {
                    i += 1;
                    if c == b'\n' {
                        line += 1;
                        line_start = i;
                    }
                    continue;
                }
            };
            let item = Fragment { kind, range: start..end, line, offset: start - line_start };
            for (relative, _) in src[start..end].match_indices('\n') {
                line += 1;
                line_start = start + relative + 1;
            }
            i = end;
            return Some(item);
        }
        None
    })
}

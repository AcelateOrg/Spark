//! Two changes of one file: scenes and prefabs are merged object by object like `spark merge`, other texts line by line.

use std::collections::HashMap;

pub use spark_scene::merge::Side;

/// Texts with more lines on both sides than this are not compared line by line.
const LINES: usize = 20_000;
/// Cells of the table that finds common lines.
const TABLE: usize = 16_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged {
    pub bytes: Vec<u8>,
    /// Places where both sides changed the same; the preferred side was taken there.
    pub conflicts: usize,
}

/// Merges what `ours` and `theirs` changed since `base`. `None` = the file cannot be merged, one side has to win.
pub fn merge(path: &str, base: &[u8], ours: &[u8], theirs: &[u8], prefer: Side) -> Option<Merged> {
    if ours == theirs || theirs == base {
        return Some(Merged { bytes: ours.to_vec(), conflicts: 0 });
    }
    if ours == base {
        return Some(Merged { bytes: theirs.to_vec(), conflicts: 0 });
    }
    let text = |bytes| std::str::from_utf8(bytes).ok().filter(|t| !t.contains('\0'));
    let (base, ours, theirs) = (text(base)?, text(ours)?, text(theirs)?);
    let ending = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if matches!(ending.as_str(), "scene" | "prefab") {
        let read = |text| spark_scene::parse(text).ok().map(|l| l.file);
        let (base, ours, theirs) = (read(base)?, read(ours)?, read(theirs)?);
        if ours.kind != theirs.kind {
            return None;
        }
        let done = spark_scene::merge::merge(&base, &ours, &theirs, &HashMap::new(), prefer);
        let text = spark_scene::to_string(&done.file).ok()?;
        return Some(Merged { bytes: text.into_bytes(), conflicts: done.conflicts.len() });
    }
    let (text, conflicts) = lines(base, ours, theirs, prefer)?;
    // Lines that fit each other are not always a whole that fits.
    if ending == "json" && serde_json::from_str::<serde_json::Value>(&text).is_err() {
        return None;
    }
    Some(Merged { bytes: text.into_bytes(), conflicts })
}

/// Merges texts line by line. `None` = too long.
fn lines(base: &str, ours: &str, theirs: &str, prefer: Side) -> Option<(String, usize)> {
    let b: Vec<&str> = base.split_inclusive('\n').collect();
    let o: Vec<&str> = ours.split_inclusive('\n').collect();
    let t: Vec<&str> = theirs.split_inclusive('\n').collect();
    let (in_ours, in_theirs) = (same_lines(&b, &o)?, same_lines(&b, &t)?);
    let mut out = String::with_capacity(ours.len().max(theirs.len()));
    let mut conflicts = 0;
    let (mut at_b, mut at_o, mut at_t) = (0, 0, 0);
    loop {
        // The next line of the base that both sides kept.
        let next = (at_b..b.len()).find_map(|i| Some((i, in_ours[i]?, in_theirs[i]?)));
        let (to_b, to_o, to_t) = next.unwrap_or((b.len(), o.len(), t.len()));
        let (was, mine, other) = (&b[at_b..to_b], &o[at_o..to_o], &t[at_t..to_t]);
        let part = if mine == other || other == was {
            mine
        } else if mine == was {
            other
        } else {
            conflicts += 1;
            if prefer == Side::Ours { mine } else { other }
        };
        // A last line without its end must not run into what follows.
        for line in part {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(line);
        }
        let Some((i, j, k)) = next else { break };
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(b[i]);
        (at_b, at_o, at_t) = (i + 1, j + 1, k + 1);
    }
    Some((out, conflicts))
}

/// For every line of `a` the line of `b` it stayed, along a longest common subsequence.
fn same_lines(a: &[&str], b: &[&str]) -> Option<Vec<Option<usize>>> {
    let mut out = vec![None; a.len()];
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(x, y)| x == y).count();
    for (i, slot) in out[..start].iter_mut().enumerate() {
        *slot = Some(i);
    }
    let shift = b.len() - end;
    for (i, slot) in out[a.len() - end..].iter_mut().enumerate() {
        *slot = Some(shift + i);
    }
    let (x, y) = (&a[start..a.len() - end], &b[start..b.len() - end]);
    if x.is_empty() || y.is_empty() {
        return Some(out);
    }
    if x.len() > LINES || y.len() > LINES || x.len() * y.len() > TABLE {
        return None;
    }
    let width = y.len() + 1;
    let mut table = vec![0u32; (x.len() + 1) * width];
    for (i, line) in x.iter().enumerate().rev() {
        for (j, other) in y.iter().enumerate().rev() {
            let here =
                if line == other { table[(i + 1) * width + j + 1] + 1 } else { table[(i + 1) * width + j].max(table[i * width + j + 1]) };
            table[i * width + j] = here;
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < x.len() && j < y.len() {
        if x[i] == y[j] {
            out[start + i] = Some(start + j);
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    Some(out)
}

//! Keys that keep siblings in order. A node that is put between two others gets a key between theirs, so the place of
//! one node changes without renumbering the rest, and two people who insert at the same place do not disturb each other.

const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
/// Longer keys come only from a broken or hostile editor.
const LONGEST: usize = 2048;

fn digit(b: u8) -> usize {
    DIGITS.binary_search(&b).unwrap_or(0)
}

/// Keys never end with the lowest digit: nothing would fit in front of them.
pub(crate) fn is_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= LONGEST && !key.ends_with('0') && key.bytes().all(|b| DIGITS.contains(&b))
}

/// Evenly spread keys for `count` siblings of a file.
pub(crate) fn spread(count: usize) -> impl Iterator<Item = String> {
    let mut width = 1;
    let mut room = 62usize;
    while room <= count + 1 {
        room *= 62;
        width += 1;
    }
    (1..=count).map(move |i| {
        let mut rest = i * (room / (count + 1));
        let mut key = vec![b'V'; width + 1];
        for slot in key[..width].iter_mut().rev() {
            *slot = DIGITS[rest % 62];
            rest /= 62;
        }
        text(key)
    })
}

fn text(key: Vec<u8>) -> String {
    key.into_iter().map(char::from).collect()
}

/// A key after `low` and before `high` (`None` = no neighbour there). `salt` makes the keys of two people who insert at
/// the same place differ. `None` when the neighbours leave no room because they are equal or out of order.
pub(crate) fn between(low: Option<&str>, high: Option<&str>, salt: u64) -> Option<String> {
    let a = low.unwrap_or("").as_bytes();
    let mut limit = high.map(str::as_bytes);
    if limit.is_some_and(|b| a >= b) {
        return None;
    }
    let mut key = Vec::new();
    for i in 0.. {
        let from = a.get(i).map_or(0, |b| digit(*b));
        let to = match limit {
            Some(b) => digit(*b.get(i)?),
            None => 62,
        };
        if from == to {
            key.push(DIGITS[from]);
        } else if to - from > 1 {
            // Something is usually added at the end: small steps there keep the keys short.
            key.push(DIGITS[if limit.is_none() && i < a.len() { from + 1 } else { (from + to) / 2 }]);
            break;
        } else {
            key.push(DIGITS[from]);
            limit = None;
        }
    }
    let plain = text(key);
    let mut salted = plain.clone();
    let mut rest = salt;
    for _ in 0..3 {
        salted.push(char::from(DIGITS[1 + (rest % 61) as usize]));
        rest /= 61;
    }
    // The plain key can be the beginning of the upper neighbour; the salt could then step over it.
    Some(if high.is_none_or(|h| salted.as_str() < h) { salted } else { plain })
}

/// The positions of a longest run of `keys` that is already in order; the others get new keys.
pub(crate) fn in_order(keys: &[Option<&str>]) -> Vec<bool> {
    let mut ends: Vec<usize> = Vec::new();
    let mut before = vec![usize::MAX; keys.len()];
    for (i, key) in keys.iter().enumerate() {
        let Some(key) = key else { continue };
        let at = ends.partition_point(|&e| keys[e] < Some(*key));
        if at > 0 {
            before[i] = ends[at - 1];
        }
        if at == ends.len() { ends.push(i) } else { ends[at] = i }
    }
    let mut keep = vec![false; keys.len()];
    let mut at = ends.last().copied();
    while let Some(i) = at.filter(|i| *i != usize::MAX) {
        keep[i] = true;
        at = Some(before[i]);
    }
    keep
}

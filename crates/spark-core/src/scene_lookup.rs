//! Finding objects by name or tag without walking the scene.
//!
//! `Object::name` is a plain public field, so nothing announces a rename. Every path that hands out a mutable object
//! marks its slot instead, and the next search re-reads only the marked slots. A game that never searches pays one bit
//! per edited object; a game that searches every frame pays for what it changed, not for the size of its world.

use std::collections::{BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Mutex, PoisonError};

use crate::scene::Object;

/// Hash of a name or a tag. The two kinds never share a bucket; a collision inside a kind is resolved by the caller,
/// which compares the live string.
fn key(kind: u8, text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    (kind, text).hash(&mut hasher);
    hasher.finish()
}

#[derive(Default)]
struct State {
    /// Slot indices by key, in slot order: a search answers in the order of `Scene::iter`.
    buckets: HashMap<u64, BTreeSet<u32>>,
    /// The keys each slot is filed under.
    filed: Vec<Vec<u64>>,
    /// Slots that may have changed since they were filed, and the same as one bit per slot.
    edited: Vec<u32>,
    marked: Vec<u64>,
}

impl State {
    fn touch(&mut self, index: u32) {
        let (word, bit) = ((index / u64::BITS) as usize, 1u64 << (index % u64::BITS));
        if self.marked.len() <= word {
            self.marked.resize(word + 1, 0);
        }
        if self.marked[word] & bit == 0 {
            self.marked[word] |= bit;
            self.edited.push(index);
        }
    }

    fn refresh<'a>(&mut self, object: impl Fn(u32) -> Option<&'a Object>) {
        for index in std::mem::take(&mut self.edited) {
            self.marked[(index / u64::BITS) as usize] &= !(1 << (index % u64::BITS));
            let mut keys = Vec::new();
            if let Some(object) = object(index) {
                // Most objects of a big level have no name to look for.
                if !object.name.is_empty() {
                    keys.push(key(0, &object.name));
                }
                keys.extend(object.tags().iter().map(|tag| key(1, tag)));
            }
            let slot = index as usize;
            if self.filed.len() <= slot {
                self.filed.resize_with(slot + 1, Vec::new);
            }
            if self.filed[slot] == keys {
                continue;
            }
            for old in std::mem::take(&mut self.filed[slot]) {
                if let Some(bucket) = self.buckets.get_mut(&old) {
                    bucket.remove(&index);
                    if bucket.is_empty() {
                        self.buckets.remove(&old);
                    }
                }
            }
            for &new in &keys {
                self.buckets.entry(new).or_default().insert(index);
            }
            self.filed[slot] = keys;
        }
    }
}

/// The search index of a scene. Derived state: never part of a snapshot.
#[derive(Default)]
pub(crate) struct Lookup(Mutex<State>);

impl Lookup {
    /// The object in this slot was added, removed or handed out for editing.
    pub fn touch(&mut self, index: u32) {
        self.0.get_mut().unwrap_or_else(PoisonError::into_inner).touch(index);
    }

    /// Forgets everything; the first `slots` slots are read again by the next search.
    pub fn reset(&mut self, slots: usize) {
        let state = self.0.get_mut().unwrap_or_else(PoisonError::into_inner);
        *state = State::default();
        for index in 0..slots as u32 {
            state.touch(index);
        }
    }

    /// Slots that may hold an object with this name (`tag` = with this tag instead), in slot order. The caller checks
    /// the live object: two texts can share a hash.
    pub fn slots<'a>(&self, text: &str, tag: bool, object: impl Fn(u32) -> Option<&'a Object>) -> Vec<u32> {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.refresh(object);
        state.buckets.get(&key(u8::from(tag), text)).map(|bucket| bucket.iter().copied().collect()).unwrap_or_default()
    }
}

impl std::fmt::Debug for Lookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Lookup")
    }
}

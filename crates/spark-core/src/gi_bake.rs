//! Versioned, fixed-budget diffuse GI cache. The renderer owns the lighting algorithm and scene
//! fingerprint; this module handles only the portable wire format and read-only asset contract.
//!
//! SPARKGI + one version byte, little-endian box count, then for each box its SHA-256 scene key,
//! cell count and 40-byte cells. A trailing SHA-256 covers the entire preceding stream. It detects
//! accidental damage; it is not a signature. Validate every cell even after a checksum match.

use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

use crate::{render::GiVolumes, sha256::Sha256, vfs};

const MAGIC: &[u8; 8] = b"SPARKGI\x01";
const HEADER_BYTES: usize = MAGIC.len() + 4;
const DIGEST_BYTES: usize = 32;
const BOX_HEADER: usize = DIGEST_BYTES + 4;
const MAX_BYTES: usize = HEADER_BYTES + GiVolumes::MAX_VOLUMES * BOX_HEADER + GiVolumes::CAPACITY * CELL_BYTES + DIGEST_BYTES;

pub const CELL_BYTES: usize = 40;
pub type SceneKey = [u8; 32];
pub type Cell = [u8; CELL_BYTES];

/// Per authored room, not atlas position. Only the renderer publishes these observations; the
/// loader never mutates a snapshot after a level or script has replaced it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum GiStreamStatus {
    Idle,
    Queued,
    Loading,
    Ready,
    Missing,
    Invalid,
    Stale,
    Unavailable,
}

#[derive(Debug)]
struct StreamPlan {
    root: PathBuf,
    paths: Vec<String>,
    status: [AtomicU8; GiVolumes::MAX_VOLUMES],
}

/// One assignment is one generation, even for the same paths (explicit retry / reload).
/// Render settings clones share the generation and its read-only progress, not the probe data.
#[derive(Clone, Debug)]
pub struct GiStream(Arc<StreamPlan>);

impl PartialEq for GiStream {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl GiStream {
    /// Validate names only. In particular do not stat the game folder, decompress a pack or
    /// open a file from a script setter.
    pub fn new(root: &Path, paths: &[String]) -> Result<Self, String> {
        if !(1..=GiVolumes::MAX_VOLUMES).contains(&paths.len()) {
            return Err("expected one to four GI cache paths".into());
        }
        let paths = paths.iter().map(|name| GiBake::asset_name(name)).collect::<Result<_, _>>()?;
        Ok(Self(Arc::new(StreamPlan { root: root.to_owned(), paths, status: Default::default() })))
    }

    pub fn root(&self) -> &Path {
        &self.0.root
    }

    pub fn paths(&self) -> &[String] {
        &self.0.paths
    }

    pub fn statuses(&self) -> impl ExactSizeIterator<Item = &'static str> + '_ {
        const LABEL: [&str; 8] = ["idle", "queued", "loading", "ready", "missing", "invalid", "stale", "unavailable"];
        self.0.status[..self.0.paths.len()].iter().map(|s| LABEL[s.load(Ordering::Relaxed) as usize])
    }

    /// The labels carry no other data or synchronization responsibility.
    #[doc(hidden)]
    pub fn publish(&self, statuses: [GiStreamStatus; GiVolumes::MAX_VOLUMES]) {
        for (slot, state) in self.0.status.iter().zip(statuses) {
            slot.store(state as u8, Ordering::Relaxed);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Region {
    key: SceneKey,
    cells: Range<usize>,
}

/// Validated, immutable bytes. Cloning render settings never copies the irradiance data.
#[derive(Clone, PartialEq)]
pub struct GiBake {
    name: String,
    bytes: Arc<[u8]>,
    regions: Vec<Region>,
    digest: [u8; DIGEST_BYTES],
}

impl std::fmt::Debug for GiBake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GiBake").field("name", &self.name).field("boxes", &self.regions.len()).field("bytes", &self.bytes.len()).finish()
    }
}

fn digest(bytes: &[u8]) -> [u8; DIGEST_BYTES] {
    let mut sha = Sha256::new();
    sha.update(bytes);
    sha.finalize()
}

fn valid_cell(cell: &Cell) -> bool {
    let words = cell.as_chunks::<2>().0;
    let channel = |i: usize| u16::from_le_bytes(words[i]);
    // Six mean hit distances are non-negative (0..32 m). The last two halfs are valid and padding.
    words.iter().all(|word| u16::from_le_bytes(*word) & 0x7c00 != 0x7c00)
        && [3, 7, 11, 15, 16, 17].into_iter().all(|i| channel(i) <= 0x5000)
        && matches!(channel(18), 0 | 0x3c00)
        && channel(19) == 0
}

impl GiBake {
    /// Use the same portable relative path for the CLI and the script, never an arbitrary output path.
    pub fn asset_name(path: &str) -> Result<String, String> {
        if path.len() > 4096 || path.chars().any(char::is_control) {
            return Err("invalid or oversized GI asset path".into());
        }
        let name = vfs::game_relative(path)?;
        if name != path.replace('\\', "/") || !name.ends_with(".sparkgi") || name.ends_with("/.sparkgi") || name == ".sparkgi" {
            return Err("use a game-relative .sparkgi file, e.g. assets/rooms.sparkgi".into());
        }
        for part in name.split('/') {
            let base = part.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
            if base.is_empty()
                || part.ends_with(['.', ' '])
                || part.contains(['<', '>', '"', '|', '?', '*'])
                || matches!(base.as_str(), "CON" | "NUL" | "PRN" | "AUX")
                || ((base.starts_with("COM") || base.starts_with("LPT")) && base.len() == 4 && base.as_bytes()[3].is_ascii_digit())
            {
                return Err(format!("invalid GI asset path component '{part}'"));
            }
        }
        Ok(name)
    }

    /// Missing caches are normal on the first bake; malformed caches must never reach the renderer.
    pub fn load(root: &Path, path: &str) -> Result<Option<Self>, String> {
        let name = Self::asset_name(path)?;
        let bytes = vfs::read_cache(root, &name, MAX_BYTES as u64)?;
        bytes.map(|bytes| Self::decode(name, bytes)).transpose()
    }

    pub fn encode(path: &str, boxes: &[(SceneKey, Vec<Cell>)]) -> Result<Self, String> {
        let name = Self::asset_name(path)?;
        if !(1..=GiVolumes::MAX_VOLUMES).contains(&boxes.len()) {
            return Err("expected one to four fixed GI volumes".into());
        }
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&(boxes.len() as u32).to_le_bytes());
        let mut left = GiVolumes::CAPACITY;
        for (key, cells) in boxes {
            if cells.is_empty() || cells.len() > left {
                return Err("GI bake exceeds the atlas capacity".into());
            }
            left -= cells.len();
            bytes.extend_from_slice(key);
            bytes.extend_from_slice(&(cells.len() as u32).to_le_bytes());
            bytes.extend_from_slice(cells.as_flattened());
        }
        bytes.extend_from_slice(&digest(&bytes));
        Self::decode(name, bytes)
    }

    fn decode(name: String, bytes: Vec<u8>) -> Result<Self, String> {
        if !(HEADER_BYTES + DIGEST_BYTES..=MAX_BYTES).contains(&bytes.len()) || !bytes.starts_with(MAGIC) {
            return Err("invalid or unsupported .sparkgi header; run spark bake-gi again".into());
        }
        let (body, footer) = bytes.split_at(bytes.len() - DIGEST_BYTES);
        let digest = digest(body);
        if digest != footer {
            return Err("GI cache checksum mismatch".into());
        }
        let count = u32::from_le_bytes(body[8..HEADER_BYTES].try_into().unwrap()) as usize;
        if !(1..=GiVolumes::MAX_VOLUMES).contains(&count) {
            return Err("invalid GI volume count".into());
        }
        let mut at = HEADER_BYTES;
        let mut left = GiVolumes::CAPACITY;
        let mut regions = Vec::with_capacity(count);
        for _ in 0..count {
            let header = body.get(at..at + BOX_HEADER).ok_or("truncated GI volume header")?;
            let key = header[..DIGEST_BYTES].try_into().unwrap();
            let n = u32::from_le_bytes(header[DIGEST_BYTES..].try_into().unwrap()) as usize;
            if n == 0 || n > left {
                return Err("invalid GI cell count".into());
            }
            left -= n;
            at += BOX_HEADER;
            let cells = at..at + n * CELL_BYTES;
            let data = body.get(cells.clone()).ok_or("truncated GI cell data")?;
            if !data.as_chunks::<CELL_BYTES>().0.iter().all(valid_cell) {
                return Err("non-finite or invalid GI probe data".into());
            }
            if regions.iter().any(|r: &Region| r.key == key) {
                return Err("duplicate GI region key".into());
            }
            at = cells.end;
            regions.push(Region { key, cells });
        }
        if at != body.len() {
            return Err("trailing GI cache data".into());
        }
        Ok(Self { name, bytes: bytes.into(), regions, digest })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
    pub fn volume_count(&self) -> usize {
        self.regions.len()
    }
    pub fn probe_count(&self) -> usize {
        self.regions.iter().map(|r| r.cells.len() / CELL_BYTES).sum()
    }

    pub fn lookup(&self, key: &SceneKey, count: usize) -> Option<&[Cell]> {
        let region = self.regions.iter().find(|r| &r.key == key)?;
        let cells = self.bytes[region.cells.clone()].as_chunks::<CELL_BYTES>().0;
        (cells.len() == count).then_some(cells)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gi_cache_rejects_bad_dimensions_and_float_payloads_even_with_a_matching_checksum() {
        let name = "assets/rooms.sparkgi";
        let bake = GiBake::encode(name, &[([7; 32], vec![[0; CELL_BYTES]])]).unwrap();
        let decode = |bytes| GiBake::decode(name.into(), bytes);
        assert_eq!(decode(bake.bytes().to_vec()).unwrap(), bake);
        assert!(bake.lookup(&[7; 32], 2).is_none());
        for n in 0..bake.bytes().len() {
            assert!(decode(bake.bytes()[..n].to_vec()).is_err());
        }
        let mut damaged = bake.bytes().to_vec();
        damaged[HEADER_BYTES] ^= 1;
        assert!(decode(damaged).is_err());
        let resign = |mut body: Vec<u8>| {
            body.extend_from_slice(&digest(&body));
            decode(body)
        };
        let body = &bake.bytes()[..bake.bytes().len() - DIGEST_BYTES];
        let mut count = body.to_vec();
        count[HEADER_BYTES + DIGEST_BYTES..HEADER_BYTES + BOX_HEADER].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(resign(count).is_err());
        let mut nan = body.to_vec();
        nan[HEADER_BYTES + BOX_HEADER..][..2].copy_from_slice(&0x7e00u16.to_le_bytes());
        assert!(resign(nan).is_err());
        let mut extra = body.to_vec();
        extra.push(0);
        assert!(resign(extra).is_err());
        let mut old = body.to_vec();
        old[7] = 0;
        assert!(resign(old).is_err());
        for path in ["../a.sparkgi", "foo/../a.sparkgi", "/root.sparkgi", "C:/a.sparkgi", "foo:bar.sparkgi", "main.luau", "CON.sparkgi"] {
            assert!(GiBake::asset_name(path).is_err(), "{path}");
        }
    }
}

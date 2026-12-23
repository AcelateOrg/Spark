//! The `.sparklight` file: `SPKLIGHT` and a version, then sizes, surfaces, shapes and texels packed with zlib, then a
//! SHA-256 of all of it. It finds damage; it is no signature.

use std::path::Path;

use super::{LAYERS, Lightmap, Shape, Surface};
use crate::{sha256::Sha256, vfs};

const MAGIC: &[u8; 9] = b"SPKLIGHT\x01";
const DIGEST: usize = 32;
/// Largest side of a page and most pages of one file.
pub(super) const MAX_SIDE: u32 = 2048;
pub(super) const MAX_PAGES: u32 = 64;
const MAX_FILE: u64 = 1 << 30;
/// Most vertices of all shapes together.
const MAX_VERTICES: usize = 64 << 20;

/// The path of a file with baked light inside the game folder, checked the same way for the command and the script.
pub fn asset_name(path: &str) -> Result<String, String> {
    let stem = path.strip_suffix(".sparklight").ok_or("use a file ending in .sparklight, e.g. assets/city.sparklight")?;
    let name = crate::gi_bake::GiBake::asset_name(&format!("{stem}.sparkgi")).map_err(|e| e.replace(".sparkgi", ".sparklight"))?;
    Ok(name.replace(".sparkgi", ".sparklight"))
}

/// Reads baked light. `None`: there is no such file yet, as before the first bake.
pub fn load(root: &Path, path: &str) -> Result<Option<Lightmap>, String> {
    let name = asset_name(path)?;
    vfs::read_cache(root, &name, MAX_FILE)?.map(|bytes| Lightmap::decode(name, &bytes)).transpose()
}

fn digest(bytes: &[u8]) -> [u8; DIGEST] {
    let mut sha = Sha256::new();
    sha.update(bytes);
    sha.finalize()
}

impl Lightmap {
    pub fn encode(&mut self) -> Vec<u8> {
        let mut raw = Vec::with_capacity(self.texels.len() * 4 + 1024);
        let mut put = |v: u32| raw.extend_from_slice(&v.to_le_bytes());
        for v in [self.size, self.pages, self.surfaces.len() as u32, self.shapes.len() as u32] {
            put(v);
        }
        for s in &self.surfaces {
            for v in [s.key as u32, (s.key >> 32) as u32, s.shape, s.page] {
                put(v);
            }
            s.rect.iter().for_each(|v| put(v.to_bits()));
        }
        for shape in &self.shapes {
            let (from, indices) = shape.split.as_ref().map_or((&[][..], &[][..]), |(a, b)| (a, b));
            for v in [shape.uvs.len() as u32, from.len() as u32, indices.len() as u32] {
                put(v);
            }
            shape.uvs.iter().for_each(|uv| put(u32::from(uv[0]) | u32::from(uv[1]) << 16));
            from.iter().chain(indices).for_each(|&v| put(v));
        }
        self.texels.iter().for_each(|&v| put(v));
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&(raw.len() as u64).to_le_bytes());
        out.extend(miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6));
        self.digest = digest(&out);
        out.extend_from_slice(&self.digest);
        out
    }

    pub(super) fn decode(name: String, bytes: &[u8]) -> Result<Self, String> {
        let head = MAGIC.len() + 8;
        if bytes.len() < head + DIGEST || !bytes.starts_with(MAGIC) {
            return Err(format!("{name}: not a .sparklight file of this version; run spark bake-light again"));
        }
        let (body, footer) = bytes.split_at(bytes.len() - DIGEST);
        let digest = digest(body);
        if digest != footer {
            return Err(format!("{name}: the file is damaged; run spark bake-light again"));
        }
        let length = u64::from_le_bytes(body[MAGIC.len()..head].try_into().unwrap());
        let bad = || format!("{name}: the contents make no sense; run spark bake-light again");
        let raw =
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&body[head..], length.min(4 << 30) as usize).map_err(|_| bad())?;
        let (words, rest) = raw.as_chunks::<4>();
        let mut words = words.iter().map(|w| u32::from_le_bytes(*w));
        let left = words.len();
        let mut next = || words.next().ok_or_else(bad);
        let [size, pages, surface_count, shape_count] = [next()?, next()?, next()?, next()?];
        if !rest.is_empty() || !(1..=MAX_SIDE).contains(&size) || !(1..=MAX_PAGES).contains(&pages) {
            return Err(bad());
        }
        if surface_count as usize > left / 8 || shape_count as usize > left / 3 {
            return Err(bad());
        }
        let mut surfaces = Vec::with_capacity(surface_count as usize);
        for _ in 0..surface_count {
            let key = u64::from(next()?) | u64::from(next()?) << 32;
            let (shape, page) = (next()?, next()?);
            let rect = [next()?, next()?, next()?, next()?].map(f32::from_bits);
            let inside = rect.iter().all(|v| (0.0..=1.0).contains(v)) && rect[0] + rect[2] <= 1.001 && rect[1] + rect[3] <= 1.001;
            if shape >= shape_count || page >= pages || !inside {
                return Err(bad());
            }
            surfaces.push(Surface { key, shape, page, rect });
        }
        let mut shapes = Vec::with_capacity(shape_count as usize);
        let mut vertices = 0;
        for _ in 0..shape_count {
            let [uvs, from, indices] = [next()?, next()?, next()?].map(|n| n as usize);
            vertices += uvs + from + indices;
            if vertices > MAX_VERTICES.min(left)
                || (from != 0 && from != uvs)
                || !indices.is_multiple_of(3)
                || (from == 0) != (indices == 0)
            {
                return Err(bad());
            }
            let uvs = (0..uvs).map(|_| next().map(|v| [v as u16, (v >> 16) as u16])).collect::<Result<Vec<_>, _>>()?;
            let from = (0..from).map(|_| next()).collect::<Result<Vec<_>, _>>()?;
            let indices = (0..indices).map(|_| next()).collect::<Result<Vec<_>, _>>()?;
            if indices.iter().any(|&i| i as usize >= from.len()) {
                return Err(bad());
            }
            shapes.push(Shape { split: (!from.is_empty()).then_some((from, indices)), uvs });
        }
        let texels: Vec<u32> = words.collect();
        if texels.len() as u64 != u64::from(size) * u64::from(size) * u64::from(pages * LAYERS) {
            return Err(bad());
        }
        Ok(Self { name, digest, size, pages, texels, shapes, surfaces })
    }
}

//! The clusters of an imported model (virtual geometry), in a file beside its cache. The cache holds the coarse meshes
//! that stand in for them, so a model stays usable without this file.
//!
//! `magic | sha256 of the .spmdl | length of the table: u32 | zlib(bincode(tables)) | pages`, every page compressed on
//! its own: the renderer reads them one by one when they come into view.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use spark_clusters::{Options, Streams};
use spark_types::MeshId;
use spark_types::virtual_mesh::{PageSource, VirtualMesh, VirtualTable};

use super::{MAX_DECODED, fingerprint, supports_static_lod};
use crate::sink::{PreparedModel, SheenStreams};

pub const EXTENSION: &str = "spvgm";
const MAGIC: &[u8; 8] = b"SPKVGM01";
const HEADER: usize = 44;

pub type Meshes = BTreeMap<MeshId, VirtualMesh>;

/// The cluster file of a model cache: `hull.glb.spmdl` has `hull.glb.spvgm` beside it.
pub fn file_of(cache: &Path) -> PathBuf {
    cache.with_extension(EXTENSION)
}

/// Builds the clusters of every mesh that can have them and puts the coarse stand-ins in place of the meshes.
pub(super) fn build(prepared: &mut PreparedModel, sheen: &mut SheenStreams) -> Result<Meshes, String> {
    let mut out = Meshes::new();
    let name = prepared.model.name.clone();
    for primitive in prepared.model.meshes.iter().flatten().filter(|p| supports_static_lod(p)) {
        let id = primitive.mesh;
        let Some((mesh, _)) = prepared.meshes.get_mut(id.0 as usize) else { continue };
        // See-through surfaces are sorted and drawn whole.
        if out.contains_key(&id) || mesh.triangle_count() < spark_clusters::MIN_TRIANGLES || primitive.material.is_transparent() {
            continue;
        }
        let streams = Streams { uv2: prepared.uv2.get(&id).map(Box::as_ref), sheen: sheen.get(&id).map(Box::as_ref) };
        let built = match spark_clusters::build(mesh, streams, Options::default(), &|| false) {
            Ok(built) => built,
            Err(why) => {
                log::warn!("{name}: a mesh stays ordinary: {why}");
                continue;
            }
        };
        if let Some(uvs) = prepared.uv2.get_mut(&id) {
            *uvs = built.kept.iter().map(|&i| uvs[i as usize]).collect();
        }
        if let Some(uvs) = sheen.get_mut(&id) {
            *uvs = built.kept.iter().map(|&i| uvs[i as usize]).collect();
        }
        // The bounds stay those of the original.
        *mesh = built.fallback;
        out.insert(id, built.mesh);
    }
    Ok(out)
}

pub(super) fn encode(model: &[u8], meshes: Meshes) -> Result<Vec<u8>, String> {
    let mut pages = Vec::new();
    let mut tables: Vec<(MeshId, VirtualTable)> = Vec::new();
    for (id, mesh) in meshes {
        let mut table = Arc::unwrap_or_clone(mesh.table);
        let PageSource::Memory(data) = mesh.source else { continue };
        for (page, records) in table.pages.iter_mut().zip(data) {
            let packed = miniz_oxide::deflate::compress_to_vec_zlib(bytemuck::cast_slice(&records), 6);
            page.offset = pages.len() as u64;
            page.stored = packed.len() as u32;
            pages.extend(packed);
        }
        tables.push((id, table));
    }
    let tables = bincode::serde::encode_to_vec(&tables, bincode::config::standard()).map_err(|e| e.to_string())?;
    let tables = miniz_oxide::deflate::compress_to_vec_zlib(&tables, 6);
    let mut out = MAGIC.to_vec();
    out.extend(fingerprint(model));
    out.extend(u32::try_from(tables.len()).map_err(|_| "the cluster table is too large")?.to_le_bytes());
    out.extend(tables);
    out.extend(pages);
    if out.len() as u64 > spark_types::vfs::MAX_FILE_BYTES {
        return Err(format!("the clusters of the model take {} MiB; a game file can have 1024", out.len() >> 20));
    }
    Ok(out)
}

/// Reads the tables of a cluster file that belongs to exactly this cache.
fn read(file: &Path, model: &[u8]) -> Result<Meshes, String> {
    let head = spark_types::vfs::read_range(file, 0, HEADER)?;
    if !head.starts_with(MAGIC) || head[8..40] != fingerprint(model) {
        return Err("it belongs to another import".into());
    }
    let length = u32::from_le_bytes([head[40], head[41], head[42], head[43]]);
    let packed = spark_types::vfs::read_range(file, HEADER as u64, length as usize)?;
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&packed, MAX_DECODED).map_err(|_| "it is damaged")?;
    let config = bincode::config::standard().with_limit::<MAX_DECODED>();
    let (tables, _): (Vec<(MeshId, VirtualTable)>, usize) = bincode::serde::decode_from_slice(&raw, config).map_err(|e| e.to_string())?;
    let base = HEADER as u64 + u64::from(length);
    tables
        .into_iter()
        .map(|(id, table)| {
            table.check()?;
            Ok((id, VirtualMesh { table: Arc::new(table), source: PageSource::File { path: file.to_path_buf(), base } }))
        })
        .collect()
}

/// Whether the cluster file beside a current cache is there and belongs to it.
pub fn current(cache: &Path, model: &[u8]) -> bool {
    read(&file_of(cache), model).is_ok()
}

/// The same for a file that is not where the game will find it (a staged build).
pub fn belongs(file: &[u8], model: &[u8]) -> bool {
    file.len() > HEADER && file.starts_with(MAGIC) && file[8..40] == fingerprint(model)
}

/// [`attach`] for the report of an import.
pub fn attach_to(model: &mut crate::PreparedModelWithStreams, cache: &Path, encoded: &[u8]) {
    attach(&mut model.prepared, cache, encoded);
}

/// Gives a model from the cache its clusters.
pub(super) fn attach(prepared: &mut PreparedModel, cache: &Path, model: &[u8]) {
    if model.get(40).is_none_or(|flags| flags & 2 == 0) {
        return;
    }
    let file = file_of(cache);
    match read(&file, model) {
        Ok(meshes) => {
            prepared.clusters = meshes.into_iter().filter(|(id, _)| (id.0 as usize) < prepared.meshes.len()).collect();
        }
        Err(why) => log::warn!(
            "{}: no virtual geometry, the coarse meshes are shown: '{}': {why}. Run 'spark import' again",
            prepared.model.name,
            file.display()
        ),
    }
}

//! Lines of a glTF file, or of what Blender makes of a `.blend` one: hair and fur combed in another program.
//!
//! The model loader draws triangles only and leaves lines out. Hair needs nothing else, so they are read here, on
//! their own: a model may carry both its head and the curves that grow on it.

use std::collections::BTreeMap;
use std::path::Path;

use glam::{Mat4, Vec3};
use gltf::mesh::Mode;

use crate::model::read;

/// More points than this in one file are a mistake, not a hairstyle.
const MAX_POINTS: usize = 8_000_000;

/// The curves of one node, in the space of the model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CurveSet {
    /// Name of the node, or of its mesh when the node has none.
    pub name: String,
    /// Points of every curve, from its root to its tip.
    pub curves: Vec<Vec<Vec3>>,
}

/// All line primitives of a `.glb`, `.gltf` or `.blend` file. A file without lines gives an empty list.
pub fn read(path: &Path) -> Result<Vec<CurveSet>, String> {
    let err = |e: String| format!("cannot read curves of '{}': {e}", path.display());
    let bytes = crate::blend::read(path).map_err(err)?;
    // The reader panics on some malformed files, see `ModelData::load_bytes`.
    spark_types::panics::caught(|| parse(path, &bytes))
        .unwrap_or_else(|_| Err("malformed glTF data (the glTF reader rejected it)".into()))
        .map_err(err)
}

fn parse(path: &Path, bytes: &[u8]) -> Result<Vec<CurveSet>, String> {
    let gltf = gltf::Gltf::from_slice_without_validation(bytes).map_err(|e| e.to_string())?;
    let mut buffers: Vec<Vec<u8>> = Vec::new();
    for b in gltf.buffers() {
        let data = match b.source() {
            gltf::buffer::Source::Bin => gltf.blob.clone().ok_or("missing GLB binary chunk")?,
            gltf::buffer::Source::Uri(uri) => crate::model::read_uri(path, uri, &mut BTreeMap::new())?,
        };
        if data.len() < b.length() {
            return Err(format!("buffer {} is too short", b.index()));
        }
        buffers.push(data);
    }
    let mut out = Vec::new();
    let mut points = 0;
    let Some(scene) = gltf.default_scene().or_else(|| gltf.scenes().next()) else { return Ok(out) };
    let mut queue: Vec<(gltf::Node, Mat4)> = scene.nodes().map(|n| (n, Mat4::IDENTITY)).collect();
    let mut visits = gltf.nodes().len();
    while let Some((node, parent)) = queue.pop() {
        // A node that is its own ancestor would never end.
        visits = visits.checked_sub(1).ok_or("the nodes form a loop")?;
        let place = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        queue.extend(node.children().map(|c| (c, place)));
        let Some(mesh) = node.mesh() else { continue };
        let mut set = CurveSet { name: node.name().or(mesh.name()).unwrap_or_default().to_string(), curves: Vec::new() };
        for p in mesh.primitives().filter(|p| matches!(p.mode(), Mode::Lines | Mode::LineStrip | Mode::LineLoop)) {
            let Some(accessor) = p.get(&gltf::Semantic::Positions) else { continue };
            let count = accessor.count();
            points += count;
            if points > MAX_POINTS {
                return Err(format!("more than {MAX_POINTS} points"));
            }
            let get = |b: gltf::Buffer| buffers.get(b.index()).map(|v| v.as_slice());
            let positions: Vec<[f32; 3]> = read::floats(accessor, count, get).ok_or("cannot read the points of a curve")?;
            let positions: Vec<Vec3> = positions.into_iter().map(|p| place.transform_point3(Vec3::from_array(p))).collect();
            if positions.iter().any(|p| !p.is_finite()) {
                return Err("a curve has a point that is not a number".into());
            }
            let indices: Vec<u32> =
                p.reader(get).read_indices().map(|i| i.into_u32().collect()).unwrap_or_else(|| (0..count as u32).collect());
            if indices.iter().any(|&i| i as usize >= positions.len()) {
                return Err("a curve uses a point that does not exist".into());
            }
            let chains = if p.mode() == Mode::Lines { chains(&indices, positions.len()) } else { vec![indices] };
            set.curves.extend(chains.into_iter().filter(|c| c.len() > 1).map(|c| c.iter().map(|&i| positions[i as usize]).collect()));
        }
        if !set.curves.is_empty() {
            out.push(set);
        }
    }
    out.reverse();
    Ok(out)
}

/// Separate segments joined into curves. Each starts at the point with the lowest number that has one neighbour: the
/// programs that export hair write a strand from its root.
fn chains(indices: &[u32], points: usize) -> Vec<Vec<u32>> {
    let mut next: Vec<Vec<u32>> = vec![Vec::new(); points];
    for s in indices.as_chunks::<2>().0.iter().filter(|s| s[0] != s[1]) {
        next[s[0] as usize].push(s[1]);
        next[s[1] as usize].push(s[0]);
    }
    let mut used = vec![false; points];
    let mut out = Vec::new();
    for start in 0..points {
        if used[start] || next[start].len() != 1 {
            continue;
        }
        let mut chain = vec![start as u32];
        used[start] = true;
        let mut at = start;
        // A fork goes on along its first free branch; the others have ends of their own.
        while let Some(&to) = next[at].iter().find(|&&i| !used[i as usize]) {
            used[to as usize] = true;
            chain.push(to);
            at = to as usize;
        }
        out.push(chain);
    }
    out
}

//! Vertex data of a glTF primitive in the form the engine draws: floats, triangle lists, four bones per vertex.

use gltf::accessor::{DataType, Dimensions, Iter};
use gltf::mesh::Mode;

/// Integer attributes without `normalized`: compact files store positions and the like in whole steps.
pub(crate) const QUANTIZATION: &str = "KHR_mesh_quantization";

/// Which primitives have a surface. Points and lines have none, and the engine draws nothing else.
pub(crate) fn has_triangles(mode: Mode) -> bool {
    matches!(mode, Mode::Triangles | Mode::TriangleStrip | Mode::TriangleFan)
}

/// The primitive's index list as separate triangles, every one facing the way the file means it. The vertices stay
/// where they are, so skins, morph targets and colors need no change.
pub(crate) fn triangle_list(mode: Mode, mut indices: Vec<u32>) -> Vec<u32> {
    let flat = |t: &[u32; 3]| t[0] != t[1] && t[1] != t[2] && t[2] != t[0];
    match mode {
        // Strips are joined by repeating a vertex: those triangles only exist to turn the corner.
        Mode::TriangleStrip => {
            let faces = indices.windows(3).enumerate().map(|(i, t)| if i % 2 == 0 { [t[0], t[1], t[2]] } else { [t[0], t[2], t[1]] });
            faces.filter(flat).flatten().collect()
        }
        Mode::TriangleFan => {
            let Some((&hub, rim)) = indices.split_first() else { return Vec::new() };
            rim.windows(2).map(|t| [t[0], t[1], hub]).filter(flat).flatten().collect()
        }
        _ => {
            indices.truncate(indices.len() / 3 * 3);
            indices
        }
    }
}

/// Every element of an accessor as floats, whatever numbers the file holds; sparse ones included. `None` when the
/// shape does not fit or the data is not there. An accessor without any data holds zeros, `count` of them.
pub(crate) fn floats<'a, 's, const N: usize>(
    accessor: gltf::Accessor<'a>,
    count: usize,
    get: impl Fn(gltf::Buffer<'a>) -> Option<&'s [u8]> + Clone,
) -> Option<Vec<[f32; N]>>
where
    [i8; N]: gltf::accessor::Item,
    [u8; N]: gltf::accessor::Item,
    [i16; N]: gltf::accessor::Item,
    [u16; N]: gltf::accessor::Item,
    [u32; N]: gltf::accessor::Item,
    [f32; N]: gltf::accessor::Item,
{
    let width = match accessor.dimensions() {
        Dimensions::Vec2 => 2,
        Dimensions::Vec3 => 3,
        Dimensions::Vec4 => 4,
        _ => 1,
    };
    if width != N || accessor.count() != count {
        return None;
    }
    if accessor.view().is_none() && accessor.sparse().is_none() {
        return Some(vec![[0.0; N]; count]);
    }
    let unit = accessor.normalized();
    let part = |v: f32, most: f32| if unit { (v / most).max(-1.0) } else { v };
    let out: Vec<[f32; N]> = match accessor.data_type() {
        DataType::I8 => Iter::<[i8; N]>::new(accessor, get)?.map(|v| v.map(|c| part(f32::from(c), 127.0))).collect(),
        DataType::U8 => Iter::<[u8; N]>::new(accessor, get)?.map(|v| v.map(|c| part(f32::from(c), 255.0))).collect(),
        DataType::I16 => Iter::<[i16; N]>::new(accessor, get)?.map(|v| v.map(|c| part(f32::from(c), 32767.0))).collect(),
        DataType::U16 => Iter::<[u16; N]>::new(accessor, get)?.map(|v| v.map(|c| part(f32::from(c), 65535.0))).collect(),
        DataType::U32 => Iter::<[u32; N]>::new(accessor, get)?.map(|v| v.map(|c| c as f32)).collect(),
        DataType::F32 => Iter::<[f32; N]>::new(accessor, get)?.collect(),
    };
    (out.len() == count).then_some(out)
}

/// Joints and weights, one of each per vertex.
pub(crate) type Influences = (Vec<[u16; 4]>, Vec<[f32; 4]>);

/// Four bones per vertex. A file with more (`JOINTS_1`, `JOINTS_2`, ...) keeps the four strongest of each vertex.
pub(crate) fn influences<'a, 's, F>(reader: &gltf::mesh::Reader<'a, 's, F>, count: usize) -> Option<Influences>
where
    F: Clone + Fn(gltf::Buffer<'a>) -> Option<&'s [u8]>,
{
    let set = |n: u32| {
        let joints: Vec<[u16; 4]> = reader.read_joints(n)?.into_u16().collect();
        let weights: Vec<[f32; 4]> = reader.read_weights(n)?.into_f32().collect();
        (joints.len() == count && weights.len() == count).then_some((joints, weights))
    };
    let (mut joints, mut weights) = set(0)?;
    for (more_joints, more_weights) in (1..8).map_while(set) {
        for i in 0..count {
            for (joint, weight) in more_joints[i].into_iter().zip(more_weights[i]) {
                // Replaces the weakest of the four when this one is stronger.
                let least = (0..4).fold(0, |a, b| if weights[i][b] < weights[i][a] { b } else { a });
                if weight > weights[i][least] {
                    (joints[i][least], weights[i][least]) = (joint, weight);
                }
            }
        }
    }
    for w in &mut weights {
        let sum: f32 = w.iter().sum();
        *w = if sum > 0.0 { w.map(|x| x / sum) } else { [1.0, 0.0, 0.0, 0.0] };
    }
    Some((joints, weights))
}

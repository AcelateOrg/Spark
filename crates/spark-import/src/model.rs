//! 3D models: glTF 2.0 (`.glb` / `.gltf`) loading - meshes, base-color materials, the node hierarchy,
//! skins and animation clips. Spawning and playback live in `spark_anim`.

use std::collections::BTreeMap;
use std::path::Path;

use glam::{Mat4, Quat, Vec3, Vec4};

use crate::sink::{AssetSink, SheenStreams};
use spark_types::Color;
use spark_types::material::{Material, TextureTransform};
pub(crate) mod read;
pub(crate) mod sheen;
pub(crate) mod uvs;
use sheen::{SHEEN, Sheen, SheenTexture, TEXTURE_TRANSFORM};
use spark_types::mesh::{Aabb, MeshData, Vertex};
use spark_types::{ImageData, MeshId, TextureId};

/// Handle to a model stored in [`Assets`].
pub use spark_types::ModelId;

/// One node of the model hierarchy (a bone, a mesh holder or an empty).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ModelNode {
    pub name: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    /// Index into [`ModelData::meshes`].
    pub mesh: Option<usize>,
    /// Index into [`ModelData::skins`].
    pub skin: Option<usize>,
    /// Initial morph weights, shared by the primitives of this mesh node.
    pub morph_weights: Vec<f32>,
}

/// Per-vertex bone influences of a skinned primitive (4 bones per vertex).
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SkinWeights {
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    #[serde(skip)]
    normalized: std::sync::OnceLock<bool>,
}

impl SkinWeights {
    pub fn new(joints: Vec<[u16; 4]>, weights: Vec<[f32; 4]>) -> Self {
        Self { joints, weights, normalized: std::sync::OnceLock::new() }
    }

    /// Every vertex has finite, non-negative weights that sum to one. Checked once and remembered: the renderer asks for
    /// every skinned part in every frame. Build new weights instead of editing the ones that were asked about.
    pub fn normalized(&self) -> bool {
        *self.normalized.get_or_init(|| {
            self.weights.iter().all(|weights| {
                weights.iter().all(|weight| weight.is_finite() && *weight >= 0.0) && (weights.iter().sum::<f32>() - 1.0).abs() < 1e-4
            })
        })
    }
}

/// Part of a mesh with one material.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Primitive {
    /// Bind-pose mesh (shared by every instance).
    pub mesh: MeshId,
    #[serde(with = "spark_types::material::wire")]
    pub material: Material,
    pub skin: Option<SkinWeights>,
    pub morph_targets: Vec<MorphTarget>,
    /// Generated detail meshes in increasing camera distance.
    pub lod: Vec<(f32, MeshId)>,
}

/// Per-vertex displacements for a glTF morph target. Empty arrays mean no displacement for that attribute.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct MorphTarget {
    /// From the source file at every load, so caches do not hold it.
    #[serde(skip)]
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub tangents: Vec<[f32; 3]>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Skin {
    /// Joint node indices.
    pub joints: Vec<usize>,
    pub inverse_bind: Vec<Mat4>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Property {
    Translation,
    Rotation,
    Scale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Interpolation {
    Step,
    Linear,
    /// Hermite spline: 3 values per key (in-tangent, value, out-tangent).
    Cubic,
}

/// Keyframes of one node property. Vectors use xyz, rotations are quaternions (xyzw).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Channel {
    pub node: usize,
    pub property: Property,
    pub interpolation: Interpolation,
    pub times: Vec<f32>,
    pub values: Vec<Vec4>,
}

impl Channel {
    /// Value at time `t` (clamped to the key range).
    pub fn sample(&self, t: f32) -> Vec4 {
        let n = self.times.len();
        let cubic = self.interpolation == Interpolation::Cubic;
        let value = |i: usize| if cubic { self.values[i * 3 + 1] } else { self.values[i] };
        if n == 0 || self.values.is_empty() {
            return Vec4::ZERO;
        }
        if n == 1 || t <= self.times[0] {
            return value(0);
        }
        if t >= self.times[n - 1] {
            return value(n - 1);
        }
        let i = self.times.partition_point(|&k| k <= t).saturating_sub(1).min(n - 2);
        let (t0, t1) = (self.times[i], self.times[i + 1]);
        let dt = (t1 - t0).max(1e-6);
        let k = ((t - t0) / dt).clamp(0.0, 1.0);
        let rot = self.property == Property::Rotation;
        match self.interpolation {
            Interpolation::Step => value(i),
            Interpolation::Linear => {
                let (a, b) = (value(i), value(i + 1));
                if rot { slerp(a, b, k) } else { a.lerp(b, k) }
            }
            Interpolation::Cubic => {
                let (p0, m0) = (self.values[i * 3 + 1], self.values[i * 3 + 2] * dt);
                let (p1, m1) = (self.values[(i + 1) * 3 + 1], self.values[(i + 1) * 3] * dt);
                let (k2, k3) = (k * k, k * k * k);
                let v = p0 * (2.0 * k3 - 3.0 * k2 + 1.0) + m0 * (k3 - 2.0 * k2 + k) + p1 * (-2.0 * k3 + 3.0 * k2) + m1 * (k3 - k2);
                if rot { unit_quat(Quat::from_vec4(v)).into() } else { v }
            }
        }
    }
}

fn slerp(a: Vec4, b: Vec4, k: f32) -> Vec4 {
    unit_quat(Quat::from_vec4(a)).slerp(unit_quat(Quat::from_vec4(b)), k).into()
}

/// `q` with length 1; a zero, tiny or non-finite quaternion (bad data in a file) is no rotation.
pub fn unit_quat(q: Quat) -> Quat {
    let len = q.length();
    if len.is_finite() && len > 1e-6 { q / len } else { Quat::IDENTITY }
}

/// A node hierarchy from a file is a tree: no node is its own ancestor. Deeper than `MAX_DEPTH` is fine
/// for a rig (matrices are computed by walking up), but a cycle is an error.
pub(crate) fn check_tree(nodes: &[ModelNode]) -> Result<(), String> {
    // 0 = not seen, 1 = on the current walk, 2 = known to reach a root.
    let mut state = vec![0u8; nodes.len()];
    for start in 0..nodes.len() {
        let mut path = Vec::new();
        let mut cur = Some(start);
        while let Some(i) = cur {
            match state[i] {
                2 => break,
                1 => return Err(format!("node '{}' is its own ancestor (a cycle in the node tree)", nodes[i].name)),
                _ => {}
            }
            state[i] = 1;
            path.push(i);
            cur = nodes[i].parent.filter(|p| *p < nodes.len());
        }
        for i in path {
            state[i] = 2;
        }
    }
    Ok(())
}

/// An animation (e.g. "walk").
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Clip {
    pub name: String,
    /// Seconds.
    pub duration: f32,
    pub channels: Vec<Channel>,
    pub morph_channels: Vec<MorphChannel>,
}

/// Animation of all morph weights on a node, stored in glTF keyframe order.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct MorphChannel {
    pub node: usize,
    pub interpolation: Interpolation,
    pub times: Vec<f32>,
    pub values: Vec<f32>,
    pub count: usize,
}

impl MorphChannel {
    pub fn sample(&self, time: f32) -> Vec<f32> {
        let count = self.count;
        let cubic = self.interpolation == Interpolation::Cubic;
        let value = |key: usize, component: usize, part: usize| {
            self.values[(key * if cubic { 3 } else { 1 } + if cubic { part } else { 0 }) * count + component]
        };
        let n = self.times.len();
        if n == 0 || count == 0 {
            return Vec::new();
        }
        let i = self.times.partition_point(|&t| t <= time).saturating_sub(1).min(n - 1);
        if i == n - 1 || time <= self.times[0] {
            return (0..count).map(|c| value(i, c, 1)).collect();
        }
        let dt = (self.times[i + 1] - self.times[i]).max(1e-6);
        let k = ((time - self.times[i]) / dt).clamp(0.0, 1.0);
        (0..count)
            .map(|c| match self.interpolation {
                Interpolation::Step => value(i, c, 1),
                Interpolation::Linear => value(i, c, 1) * (1.0 - k) + value(i + 1, c, 1) * k,
                Interpolation::Cubic => {
                    let (k2, k3) = (k * k, k * k * k);
                    value(i, c, 1) * (2.0 * k3 - 3.0 * k2 + 1.0)
                        + value(i, c, 2) * dt * (k3 - 2.0 * k2 + k)
                        + value(i + 1, c, 1) * (-2.0 * k3 + 3.0 * k2)
                        + value(i + 1, c, 0) * dt * (k3 - k2)
                }
            })
            .collect()
    }
}

/// A watched dependency that could not be read. Never publish this placeholder in an offline cache.
pub(crate) const UNREAD_DEPENDENCY: [u8; 32] = [0; 32];

/// A loaded model.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ModelData {
    pub name: String,
    pub nodes: Vec<ModelNode>,
    /// Top-level nodes of the default scene.
    pub roots: Vec<usize>,
    pub meshes: Vec<Vec<Primitive>>,
    pub skins: Vec<Skin>,
    pub clips: Vec<Clip>,
    /// Bind-pose bounds in model space.
    pub bounds: Aabb,
    /// External glTF files, relative to the model's folder, with their content hashes.
    /// A zero hash keeps an unreadable texture watched while the runtime shows a fallback.
    pub dependencies: BTreeMap<String, [u8; 32]>,
}

/// Match conventional exporter prefixes and left/right suffixes, never by fuzzy substring.
fn humanoid_key(name: &str) -> String {
    let name = name.rsplit([':', '|']).next().unwrap_or(name).to_ascii_lowercase();
    let name = name.strip_prefix("mixamorig").unwrap_or(&name);
    let mut side = "";
    let mut stem = name;
    for (tag, label) in [("left", "l"), ("right", "r"), ("l", "l"), ("r", "r")] {
        if let Some(rest) = name.strip_prefix(tag).filter(|r| tag.len() > 1 || r.starts_with(['.', '_', '-'])) {
            side = label;
            stem = rest;
            break;
        }
        if let Some(rest) = name.strip_suffix(tag).filter(|r| tag.len() > 1 || r.ends_with(['.', '_', '-'])) {
            side = label;
            stem = rest;
            break;
        }
    }
    let raw: String = stem.chars().filter(|c| c.is_alphanumeric()).collect();
    let key = match raw.as_str() {
        "pelvis" | "hips" => "hips",
        "arm" | "upperarm" => "upperarm",
        "forearm" | "lowerarm" => "forearm",
        "upleg" | "thigh" | "upperleg" => "thigh",
        "leg" | "shin" | "calf" | "lowerleg" => "shin",
        "shoulder" | "clavicle" => "shoulder",
        "toe" | "toebase" => "toe",
        other => other,
    };
    format!("{side}:{key}")
}

/// A rotation axis is an axial vector: through an orthogonal frame S it transforms as
/// det(S) * S. For a reflected scale that is a proper half-turn, not a quaternion
/// made from the reflection itself. Two sign flips already form the same half-turn.
fn scale_axis_frame(scale: Vec3) -> Quat {
    match (scale.x < 0.0, scale.y < 0.0, scale.z < 0.0) {
        (true, false, false) | (false, true, true) => Quat::from_xyzw(1.0, 0.0, 0.0, 0.0),
        (false, true, false) | (true, false, true) => Quat::from_xyzw(0.0, 1.0, 0.0, 0.0),
        (false, false, true) | (true, true, false) => Quat::from_xyzw(0.0, 0.0, 1.0, 0.0),
        _ => Quat::IDENTITY,
    }
}

/// Parent-first global bind transforms, including rotated armatures and unit conversions.
fn bind_frames(model: &ModelData) -> Result<Vec<(Mat4, Quat)>, String> {
    let mut frames = vec![(Mat4::IDENTITY, Quat::IDENTITY); model.nodes.len()];
    let mut done = vec![false; model.nodes.len()];
    for bone in 0..model.nodes.len() {
        let mut path = Vec::new();
        let mut next = Some(bone);
        while let Some(i) = next {
            let node = model.nodes.get(i).ok_or("missing bind pose parent")?;
            if done[i] {
                break;
            }
            if path.len() >= model.nodes.len() {
                return Err("cyclic bind pose hierarchy".into());
            }
            path.push(i);
            next = node.parent;
        }
        for i in path.into_iter().rev() {
            let node = &model.nodes[i];
            let (matrix, rotation) = node.parent.map_or((Mat4::IDENTITY, Quat::IDENTITY), |p| frames[p]);
            let q = unit_quat(node.rotation);
            let frame = rotation * q * scale_axis_frame(node.scale);
            frames[i] = (matrix * Mat4::from_scale_rotation_translation(node.scale, q, node.translation), unit_quat(frame));
            done[i] = true;
        }
    }
    Ok(frames)
}

impl ModelData {
    /// Transfer rotations in the shared model basis, compensate differing parent axes, and
    /// adapt translation offsets to the target proportions. The exact-name API stays unchanged.
    pub fn retarget_humanoid(
        &self,
        source: &ModelData,
        clip: &str,
        name: &str,
        mapping: &BTreeMap<String, String>,
    ) -> Result<Clip, String> {
        let source_clip = source.clip(clip).and_then(|i| source.clips.get(i)).ok_or_else(|| format!("unknown animation '{clip}'"))?;
        let source_frames = bind_frames(source)?;
        let target_frames = bind_frames(self)?;
        let mut exact = BTreeMap::new();
        let mut aliases = BTreeMap::<String, Option<usize>>::new();
        for (i, node) in self.nodes.iter().enumerate() {
            exact.insert(node.name.as_str(), i);
            aliases.entry(humanoid_key(&node.name)).and_modify(|v| *v = None).or_insert(Some(i));
        }
        let mut resolved = mapping.clone();
        let mut ratios = Vec::new();
        let mut lengths = BTreeMap::new();
        for (i, node) in source.nodes.iter().enumerate() {
            let found = if let Some(to) = mapping.get(&node.name) {
                exact.get(to.as_str()).copied()
            } else {
                exact.get(node.name.as_str()).copied().or_else(|| aliases.get(&humanoid_key(&node.name)).copied().flatten())
            };
            let Some(j) = found else { continue };
            let to = &self.nodes[j];
            if node.name != to.name
                && source_clip
                    .channels
                    .iter()
                    .map(|ch| ch.node)
                    .chain(source_clip.morph_channels.iter().map(|ch| ch.node))
                    .any(|bone| bone == i)
            {
                resolved.insert(node.name.clone(), to.name.clone());
            }
            if let (Some(a), Some(b)) = (node.parent, to.parent) {
                let from_len = source_frames[a].0.transform_vector3(node.translation).length();
                let to_len = target_frames[b].0.transform_vector3(to.translation).length();
                let ratio = to_len / from_len;
                if from_len > 1e-6 && to_len > 1e-6 && ratio.is_finite() {
                    ratios.push(ratio);
                    lengths.insert(i, ratio);
                }
            }
        }
        ratios.sort_by(f32::total_cmp);
        let stature = ratios.get(ratios.len() / 2).copied().unwrap_or(1.0);
        // Reuse strict validation for missing/ambiguous names, duplicate destinations, scales and morph counts.
        let mut result = self.retarget_clip(source, clip, name, &resolved, 1.0)?;
        for (from, out) in source_clip.channels.iter().zip(&mut result.channels) {
            let src = &source.nodes[from.node];
            let dst = &self.nodes[out.node];
            let (sm, sq) = src.parent.map_or((Mat4::IDENTITY, Quat::IDENTITY), |p| source_frames[p]);
            let (tm, tq) = dst.parent.map_or((Mat4::IDENTITY, Quat::IDENTITY), |p| target_frames[p]);
            let basis = tq.inverse() * sq;
            let end = unit_quat(src.rotation).inverse() * basis.inverse() * unit_quat(dst.rotation);
            let ratio = lengths.get(&from.node).copied().unwrap_or(stature);
            if from.property == Property::Translation && (!tm.is_finite() || tm.determinant().abs() < 1e-12) {
                return Err(format!("target node '{}' has a singular parent transform", dst.name));
            }
            let shift = if from.property == Property::Translation { tm.inverse() * sm } else { Mat4::IDENTITY };
            for (i, (input, value)) in from.values.iter().zip(&mut out.values).enumerate() {
                let tangent = from.interpolation == Interpolation::Cubic && i % 3 != 1;
                *value = match from.property {
                    Property::Translation => {
                        let delta = if tangent { input.truncate() } else { input.truncate() - src.translation };
                        let moved = shift.transform_vector3(delta) * ratio;
                        if tangent { moved } else { dst.translation + moved }.extend(0.0)
                    }
                    Property::Rotation => {
                        let q = basis * Quat::from_vec4(*input) * end;
                        if tangent { q.into() } else { unit_quat(q).into() }
                    }
                    Property::Scale => continue,
                };
                if !value.is_finite() {
                    return Err(format!("retargeted animation '{name}' contains a non-finite value"));
                }
            }
        }
        Ok(result)
    }

    /// Builds a clip for this skeleton from another model. The mapping is source node name to target node name;
    /// omitted names match exactly. Values are transferred relative to each node's bind pose.
    pub fn retarget_clip(
        &self,
        source: &ModelData,
        clip: &str,
        name: &str,
        mapping: &BTreeMap<String, String>,
        translation_scale: f32,
    ) -> Result<Clip, String> {
        if name.is_empty() || self.clip(name).is_some() {
            return Err(format!("animation name '{name}' is empty or already exists"));
        }
        if !translation_scale.is_finite() || translation_scale <= 0.0 {
            return Err("translation scale must be finite and greater than zero".into());
        }
        for (from, to) in mapping {
            if source.nodes.iter().filter(|node| &node.name == from).count() != 1 {
                return Err(format!("mapped source node '{from}' is missing or ambiguous"));
            }
            if self.nodes.iter().filter(|node| &node.name == to).count() != 1 {
                return Err(format!("mapped target node '{to}' is missing or ambiguous"));
            }
        }
        let source_clip = source.clip(clip).and_then(|i| source.clips.get(i)).ok_or_else(|| format!("unknown animation '{clip}'"))?;
        let mut out = Clip {
            name: name.into(),
            duration: source_clip.duration,
            channels: Vec::with_capacity(source_clip.channels.len()),
            morph_channels: Vec::new(),
        };
        let mut targets = BTreeMap::new();
        for channel in &source_clip.channels {
            let from = source.nodes.get(channel.node).ok_or("source animation refers to a missing node")?;
            if source.nodes.iter().filter(|n| n.name == from.name).count() != 1 {
                return Err(format!("source node name '{}' is ambiguous", from.name));
            }
            let target_name = mapping.get(&from.name).unwrap_or(&from.name);
            let mut matching = self.nodes.iter().enumerate().filter(|(_, n)| &n.name == target_name);
            let (index, to) = matching.next().ok_or_else(|| format!("target node '{target_name}' was not found"))?;
            if matching.next().is_some() {
                return Err(format!("target node name '{target_name}' is ambiguous"));
            }
            if let Some(previous) = targets.insert(index, channel.node)
                && previous != channel.node
            {
                return Err(format!("multiple source nodes map to '{target_name}'"));
            }
            let mut converted = channel.clone();
            converted.node = index;
            let scale = if channel.property == Property::Scale {
                if from.scale.abs().min_element() < 1e-8 {
                    return Err(format!("source node '{}' has zero bind scale", from.name));
                }
                to.scale / from.scale
            } else {
                Vec3::ONE
            };
            let rotation = unit_quat(to.rotation) * unit_quat(from.rotation).inverse();
            for (i, value) in converted.values.iter_mut().enumerate() {
                let tangent = channel.interpolation == Interpolation::Cubic && i % 3 != 1;
                *value = match channel.property {
                    Property::Translation => {
                        let v = if tangent {
                            value.truncate() * translation_scale
                        } else {
                            to.translation + (value.truncate() - from.translation) * translation_scale
                        };
                        v.extend(0.0)
                    }
                    Property::Scale => (value.truncate() * scale).extend(0.0),
                    Property::Rotation => {
                        let q = rotation * Quat::from_vec4(*value);
                        if tangent { q.into() } else { unit_quat(q).into() }
                    }
                };
                if !value.is_finite() {
                    return Err(format!("retargeted animation '{name}' contains a non-finite value"));
                }
            }
            out.channels.push(converted);
        }
        for channel in &source_clip.morph_channels {
            let from = source.nodes.get(channel.node).ok_or("source animation refers to a missing node")?;
            let target_name = mapping.get(&from.name).unwrap_or(&from.name);
            let mut matching = self.nodes.iter().enumerate().filter(|(_, n)| &n.name == target_name);
            let (index, node) = matching.next().ok_or_else(|| format!("target node '{target_name}' was not found"))?;
            if matching.next().is_some() || source.nodes.iter().filter(|n| n.name == from.name).count() != 1 {
                return Err(format!("node name '{target_name}' is ambiguous"));
            }
            let count = node.mesh.and_then(|m| self.meshes.get(m)).and_then(|p| p.first()).map_or(0, |p| p.morph_targets.len());
            if count != channel.count {
                return Err(format!("target node '{target_name}' has {count} morph targets, expected {}", channel.count));
            }
            if let Some(previous) = targets.insert(index, channel.node)
                && previous != channel.node
            {
                return Err(format!("multiple source nodes map to '{target_name}'"));
            }
            let mut converted = channel.clone();
            converted.node = index;
            out.morph_channels.push(converted);
        }
        Ok(out)
    }

    pub fn mesh_ids(&self) -> impl Iterator<Item = MeshId> + '_ {
        self.meshes
            .iter()
            .flatten()
            .flat_map(|primitive| std::iter::once(primitive.mesh).chain(primitive.lod.iter().map(|(_, mesh)| *mesh)))
    }

    pub fn clip(&self, name: &str) -> Option<usize> {
        self.clips.iter().position(|c| c.name == name)
    }

    pub fn clip_names(&self) -> Vec<String> {
        self.clips.iter().map(|c| c.name.clone()).collect()
    }

    pub fn node(&self, name: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.name == name)
    }

    /// Model-space bind matrix of a node.
    pub fn node_matrix(&self, mut node: usize) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        // Loaders reject parent cycles (`check_tree`), so a walk ends after at most every node once.
        for _ in 0..=self.nodes.len() {
            let n = &self.nodes[node];
            m = Mat4::from_scale_rotation_translation(n.scale, n.rotation, n.translation) * m;
            match n.parent {
                Some(p) => node = p,
                None => break,
            }
        }
        m
    }

    /// Loads a `.glb` / `.gltf` / `.fbx` / `.blend` file, adding its meshes and textures to `assets`.
    pub fn load(path: &Path, assets: &mut dyn AssetSink) -> Result<Self, String> {
        let err = |e: String| format!("cannot load model '{}': {e}", path.display());
        let bytes = spark_types::vfs::read(path).map_err(err)?;
        Self::load_bytes(path, &bytes, assets)
    }

    /// Like [`ModelData::load`] for file contents already in memory. `path` selects the format (`.fbx`, `.blend`, otherwise glTF),
    /// names the model and is the folder external files (textures, `.bin`) are looked up in. Malformed data gives
    /// `Err`, never a panic.
    pub fn load_bytes(path: &Path, bytes: &[u8], assets: &mut dyn AssetSink) -> Result<Self, String> {
        Self::load_bytes_cancellable(path, bytes, assets, &|| false, None)
    }

    pub(crate) fn load_bytes_cancellable(
        path: &Path,
        bytes: &[u8],
        assets: &mut dyn AssetSink,
        cancelled: &dyn Fn() -> bool,
        streams: Option<&mut SheenStreams>,
    ) -> Result<Self, String> {
        let err = |e: String| format!("cannot load model '{}': {e}", path.display());
        if cancelled() {
            return Err("model loading cancelled".into());
        }
        if path.extension().map(|e| e.eq_ignore_ascii_case("fbx")).unwrap_or(false) {
            return crate::fbx::load(path, bytes, assets);
        }
        let bytes = &*crate::blend::source(path, bytes, cancelled)?;
        // The `gltf` crate (1.4) panics on some malformed accessors (size asserts, arithmetic overflow, `unreachable!`),
        // so a bad file must not take the game down: turn any panic inside the glTF reader into an error.
        // `caught` also tells the app's panic hook that this panic is not fatal (no error box, no crash log).
        spark_types::panics::caught(|| Self::load_gltf(path, bytes, assets, cancelled, streams))
            .unwrap_or_else(|_| Err(err("malformed glTF data (the glTF reader rejected it)".into())))
    }

    fn load_gltf(
        path: &Path,
        bytes: &[u8],
        assets: &mut dyn AssetSink,
        cancelled: &dyn Fn() -> bool,
        mut streams: Option<&mut SheenStreams>,
    ) -> Result<Self, String> {
        let err = |e: String| format!("cannot load model '{}': {e}", path.display());
        let checkpoint = || if cancelled() { Err("model loading cancelled".to_owned()) } else { Ok(()) };
        // gltf-json does not list sheen among its typed extensions. Spark owns its validation;
        // keep the reader's full validation for everything else, including other required extensions.
        let mut gltf = gltf::Gltf::from_slice_without_validation(bytes).map_err(|e| err(e.to_string()))?;
        let mut json = gltf.document.into_json();
        let sheen_required = json.extensions_required.iter().any(|e| e == SHEEN);
        let transform_required = json.extensions_required.iter().any(|e| e == TEXTURE_TRANSFORM);
        let quantized = json.extensions_used.iter().any(|e| e == read::QUANTIZATION);
        prepare_document(&mut json).map_err(err)?;
        gltf.document = gltf::Document::from_json(json).map_err(|e| err(e.to_string()))?;
        let mut dependencies = BTreeMap::new();
        let mut buffers: Vec<Vec<u8>> = Vec::new();
        for b in gltf.buffers() {
            checkpoint()?;
            let data = match b.source() {
                gltf::buffer::Source::Bin => gltf.blob.clone().ok_or_else(|| err("missing GLB binary chunk".into()))?,
                gltf::buffer::Source::Uri(uri) => read_uri(path, uri, &mut dependencies).map_err(err)?,
            };
            if data.len() < b.length() {
                return Err(err(format!("buffer {} is too short", b.index())));
            }
            buffers.push(data);
        }
        let get = |b: gltf::Buffer| buffers.get(b.index()).map(|v| v.as_slice());
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let mut model = ModelData { name, bounds: Aabb::EMPTY, ..Default::default() };

        // Decode only referenced images, once even when several channels share the image.
        let mut images: Vec<Option<TextureId>> = vec![None; gltf.images().len()];
        let mut image = |index: usize, assets: &mut dyn AssetSink| -> Result<TextureId, String> {
            if let Some(id) = *images.get(index).ok_or("bad image index")? {
                return Ok(id);
            }
            checkpoint()?;
            let img = gltf.images().nth(index).ok_or("bad image index")?;
            let data = match img.source() {
                gltf::image::Source::View { view, .. } => {
                    let buf = buffers.get(view.buffer().index()).ok_or("image buffer out of range")?;
                    let end = view.offset().checked_add(view.length()).ok_or("image view out of range")?;
                    buf.get(view.offset()..end).ok_or("image view out of range")?.to_vec()
                }
                gltf::image::Source::Uri { uri, .. } => read_uri(path, uri, &mut dependencies)?,
            };
            let id = assets.add_texture(ImageData::decode(&data).map_err(|e| format!("image {index}: {e}"))?);
            images[index] = Some(id);
            Ok(id)
        };

        // Packed occlusion / roughness / metallic maps, by the images they are made of.
        let mut orm_cache: std::collections::HashMap<OrmKey, TextureId> = Default::default();
        let mut warned: Vec<String> = Vec::new();
        let mut mappings: std::collections::HashMap<usize, uvs::Slots> = Default::default();
        for mesh in gltf.meshes() {
            let mut prims = Vec::new();
            for p in mesh.primitives() {
                checkpoint()?;
                if !read::has_triangles(p.mode()) {
                    let what = format!("{:?}", p.mode()).to_lowercase();
                    log::warn!(
                        "{}: mesh '{}' has a part made of {what}: Spark draws triangles only, so it was left out",
                        model.name,
                        mesh.name().unwrap_or("?")
                    );
                    continue;
                }
                let r = p.reader(get);
                let Some(accessor) = p.get(&gltf::Semantic::Positions).filter(|a| a.view().is_some() || a.sparse().is_some()) else {
                    continue;
                };
                let count = accessor.count();
                let positions: Vec<[f32; 3]> =
                    read::floats(accessor, count, get).ok_or_else(|| err("cannot read the vertex positions of a mesh".into()))?;
                let slots = match p.material().index() {
                    Some(index) => match mappings.entry(index) {
                        std::collections::hash_map::Entry::Occupied(e) => *e.get(),
                        std::collections::hash_map::Entry::Vacant(e) => {
                            let material = gltf.as_json().materials.get(index).ok_or_else(|| err("invalid material index".into()))?;
                            *e.insert(uvs::Slots::read(material).map_err(err)?)
                        }
                    },
                    None => uvs::Slots::default(),
                };
                let coordinates = |set: u32| -> Option<Vec<[f32; 2]>> {
                    let uvs = read::floats(p.get(&gltf::Semantic::TexCoords(set))?, count, get)?;
                    uvs.iter().flatten().all(|v: &f32| v.is_finite()).then_some(uvs)
                };
                // Read the second set before anything is decided: a broken one counts as missing.
                let mut others: BTreeMap<u32, Vec<[f32; 2]>> = BTreeMap::new();
                let layout = slots.layout(|set| others.contains_key(&set) || coordinates(set).map(|uvs| others.insert(set, uvs)).is_some());
                let first = if layout.first.set == 0 { coordinates(0) } else { others.get(&layout.first.set).cloned() }.unwrap_or_default();
                let has_uv0 = layout.first.is_plain() && !first.is_empty();
                let uvs = uvs::transformed(first, layout.first.uv);
                let uv2 = layout.second.and_then(|set| if set == 0 { coordinates(0) } else { others.remove(&set) });
                let indices: Vec<u32> = r.read_indices().map(|i| i.into_u32().collect()).unwrap_or_else(|| (0..count as u32).collect());
                if let Some(bad) = indices.iter().find(|&&i| i as usize >= positions.len()) {
                    return Err(err(format!("mesh index {bad} is out of range ({} vertices)", positions.len())));
                }
                let indices = read::triangle_list(p.mode(), indices);
                let attribute = |semantic: gltf::Semantic| p.get(&semantic);
                let normals: Vec<[f32; 3]> = match attribute(gltf::Semantic::Normals).and_then(|a| read::floats(a, count, get)) {
                    Some(normals) => normals,
                    None => smooth_normals(&positions, &indices),
                };
                let tangents: Vec<[f32; 4]> =
                    attribute(gltf::Semantic::Tangents).and_then(|a| read::floats(a, count, get)).unwrap_or_default();
                let mut vertices: Vec<Vertex> = (0..positions.len())
                    .map(|i| Vertex {
                        position: positions[i],
                        normal: normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]),
                        uv: uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                        tangent: tangents.get(i).copied().unwrap_or_default(),
                        ..Default::default()
                    })
                    .collect();
                if let Some(accessor) = p.get(&gltf::Semantic::Colors(0)) {
                    use gltf::accessor::{DataType, Dimensions};
                    let valid_type = matches!(
                        (accessor.data_type(), accessor.normalized()),
                        (DataType::U8 | DataType::U16, true) | (DataType::F32, false)
                    );
                    if !valid_type || !matches!(accessor.dimensions(), Dimensions::Vec3 | Dimensions::Vec4) {
                        return Err(err("COLOR_0 requires VEC3 or VEC4 with float or normalized unsigned byte/short channels".into()));
                    }
                    // The glTF reader normalizes integers and supplies alpha = 1 for RGB. Keep
                    // these values linear; unlike Material.color, vertices are uploaded directly.
                    let colors = r.read_colors(0).ok_or_else(|| err("cannot read COLOR_0".into()))?.into_rgba_f32();
                    if colors.len() != vertices.len() {
                        return Err(err(format!("COLOR_0 has {} colors for {} vertices", colors.len(), vertices.len())));
                    }
                    for (v, color) in vertices.iter_mut().zip(colors) {
                        if !color.iter().all(|c| (0.0..=1.0).contains(c)) {
                            return Err(err("COLOR_0 channels must be finite and in 0..1".into()));
                        }
                        v.color = color;
                    }
                }
                let skin = read::influences(&r, count).map(|(joints, weights)| SkinWeights::new(joints, weights));
                let m = p.material();
                let pbr = m.pbr_metallic_roughness();
                let f = pbr.base_color_factor();
                let mut material = Material {
                    color: Color::rgba(to_srgb(f[0]), to_srgb(f[1]), to_srgb(f[2]), f[3]),
                    unlit: m.unlit(),
                    double_sided: m.double_sided(),
                    blend: match m.alpha_mode() {
                        gltf::material::AlphaMode::Blend => spark_types::material::BlendMode::Alpha,
                        _ => spark_types::material::BlendMode::Opaque,
                    },
                    // Plain models keep the classic look by default; PBR layers opt in below.
                    metallic: pbr.metallic_factor().clamp(0.0, 1.0),
                    roughness: pbr.roughness_factor().clamp(0.0, 1.0),
                    emissive: {
                        let strength = emissive_strength(m.extensions().and_then(|e| e.get(EMISSIVE_STRENGTH)));
                        let e = m.emissive_factor().map(|c| to_srgb_bright(c * strength));
                        Color::rgb(e[0], e[1], e[2])
                    },
                    map_uvs: layout.maps,
                    alpha_cutoff: match m.alpha_mode() {
                        gltf::material::AlphaMode::Mask => m.alpha_cutoff().unwrap_or(0.5).clamp(0.0, 1.0),
                        // Opaque means opaque: the alpha of the texture is ignored.
                        _ => 0.0,
                    },
                    ..Default::default()
                };
                let mut unsupported = |what: &str, on: bool| {
                    if on && !warned.contains(&what.to_string()) {
                        warned.push(what.to_string());
                        log::warn!("{}: {what} is not supported and was ignored", model.name);
                    }
                };
                for notice in &layout.notices {
                    unsupported(notice, true);
                }
                for (texture, slot) in [
                    (pbr.base_color_texture().map(|t| t.texture()), slots.base),
                    (pbr.metallic_roughness_texture().map(|t| t.texture()), slots.metallic_roughness),
                    (m.normal_texture().map(|t| t.texture()), slots.normal),
                    (m.occlusion_texture().map(|t| t.texture()), slots.occlusion),
                    (m.emissive_texture().map(|t| t.texture()), slots.emissive),
                ] {
                    let (Some(sampler), Some(slot)) = (texture.map(|t| t.sampler()), slot) else { continue };
                    let repeats = [sampler.wrap_s(), sampler.wrap_t()].map(|w| w == gltf::texture::WrappingMode::Repeat);
                    if repeats == [true; 2] {
                        continue;
                    }
                    // Only a surface that leaves the image can show the difference.
                    let source = if slot == layout.first { &uvs } else { uv2.as_ref().unwrap_or(&uvs) };
                    let leaves = source.iter().any(|uv| (0..2).any(|i| !repeats[i] && !(-0.001..=1.001).contains(&uv[i])));
                    unsupported("a clamped or mirrored texture outside 0..1 (it repeats)", slot == layout.first && leaves);
                }
                if let Some(info) = m.emissive_texture() {
                    match image(info.texture().source().index(), assets) {
                        Ok(id) => material.emissive_map = Some(id),
                        Err(e) => log::warn!("{}: {e}", model.name),
                    }
                }
                let mr = pbr.metallic_roughness_texture().map(|t| t.texture().source().index());
                let ao = m.occlusion_texture().map(|t| (t.texture().source().index(), t.strength()));
                if mr.is_some() || ao.is_some() {
                    let key = (mr, ao.map(|(i, s)| (i, s.to_bits())));
                    let made = match orm_cache.get(&key) {
                        Some(id) => Ok(*id),
                        None => {
                            let mr = mr.map(|i| image(i, assets)).transpose();
                            let ao = ao.map(|(i, s)| image(i, assets).map(|t| (t, s))).transpose();
                            match (mr, ao) {
                                (Ok(mr), Ok(ao)) => pack_orm(assets, mr, ao),
                                (Err(e), _) | (_, Err(e)) => Err(e),
                            }
                        }
                    };
                    match made {
                        Ok(id) => {
                            orm_cache.insert(key, id);
                            material.orm_map = Some(id);
                        }
                        Err(e) => log::warn!("{}: {e}", model.name),
                    }
                }
                if let Some(info) = pbr.base_color_texture() {
                    match image(info.texture().source().index(), assets) {
                        Ok(id) => material.texture = Some(id),
                        Err(e) => log::warn!("{}: {e}", model.name),
                    }
                }
                // KHR_materials_pbrSpecularGlossiness (older exporters): the diffuse part is the base color.
                if let Some(sg) = m.pbr_specular_glossiness() {
                    let f = sg.diffuse_factor();
                    material.color = Color::rgba(to_srgb(f[0]), to_srgb(f[1]), to_srgb(f[2]), f[3]);
                    material.roughness = (1.0 - sg.glossiness_factor()).clamp(0.0, 1.0);
                    if let Some(info) = sg.diffuse_texture() {
                        match image(info.texture().source().index(), assets) {
                            Ok(id) => material.texture = Some(id),
                            Err(e) => log::warn!("{}: {e}", model.name),
                        }
                    }
                }
                let mut sheen_uvs = Vec::new();
                if let Some(ext) = m.extensions().and_then(|e| e.get(SHEEN))
                    && let Some(sheen) = Sheen::read(ext, m.unlit() || m.pbr_specular_glossiness().is_some()).map_err(err)?
                {
                    material = material.with_sheen_color(sheen.color(), sheen.sheen_roughness_factor);
                    let mut map = |info: Option<SheenTexture>, slot| -> Result<(Option<TextureId>, TextureTransform), String> {
                        let Some(info) = info else { return Ok((None, TextureTransform::IDENTITY)) };
                        let (uv, notice) = info.mapping(sheen_required, transform_required, has_uv0, |set| {
                            if streams.is_none() {
                                return Ok(false);
                            }
                            // The normal loader has already resolved and fingerprinted every buffer.
                            let Some(accessor) = sheen::alternate_accessor(&p, set, skin.is_some()) else { return Ok(false) };
                            sheen::alternate_uv(&mut sheen_uvs, &vertices, slot, set, &accessor, quantized, get)
                        })?;
                        if let Some(notice) = notice {
                            unsupported(&notice, true);
                        }
                        let tex = gltf
                            .as_json()
                            .textures
                            .get(info.index as usize)
                            .ok_or_else(|| format!("{SHEEN}: invalid texture index {}", info.index))?;
                        match image(tex.source.value(), assets) {
                            Ok(id) => Ok((Some(id), uv)),
                            Err(e) if sheen_required => Err(format!("{SHEEN}: {e}")),
                            Err(e) => {
                                log::warn!("{}: {SHEEN}: {e}", model.name);
                                Ok((None, TextureTransform::IDENTITY))
                            }
                        }
                    };
                    (material.sheen_color_map, material.sheen_color_uv) = map(sheen.sheen_color_texture, 0).map_err(err)?;
                    (material.sheen_roughness_map, material.sheen_roughness_uv) = map(sheen.sheen_roughness_texture, 1).map_err(err)?;
                }
                // KHR_materials_clearcoat (Blender's "Coat"): the layer's strength and roughness. Its textures are not
                // read: the factors give the look of car paint and varnish, which is what exporters mostly write.
                if let Some(coat) = m.extensions().and_then(|e| e.get("KHR_materials_clearcoat")) {
                    (material.clearcoat, material.clearcoat_roughness) = clearcoat_factors(coat);
                    // The classic diffuse path has no coat lobe. A zero coat must not change the base material.
                    material.pbr |= material.clearcoat > 0.0;
                    unsupported(
                        "a clear coat texture (KHR_materials_clearcoat)",
                        ["clearcoatTexture", "clearcoatRoughnessTexture", "clearcoatNormalTexture"].iter().any(|k| coat.get(*k).is_some()),
                    );
                }
                // KHR_materials_iridescence: soap, oil, beetles. The thickest film stands for all of it without a texture.
                if let Some(ext) = m.extensions().and_then(|e| e.get(IRIDESCENCE)) {
                    let factor = |key: &str, default: f32| ext.get(key).and_then(|v| v.as_f64()).map_or(default, |v| v as f32);
                    let amount = factor("iridescenceFactor", 0.0);
                    if amount > 0.0 {
                        material =
                            material.with_iridescence(amount, factor("iridescenceThicknessMaximum", 400.0), factor("iridescenceIor", 1.3));
                    }
                    unsupported(
                        "an iridescence texture (KHR_materials_iridescence)",
                        ["iridescenceTexture", "iridescenceThicknessTexture"].iter().any(|k| ext.get(*k).is_some()),
                    );
                }
                // KHR_materials_anisotropy: brushed metal, hair. The factors carry the look, like the coat's.
                if let Some(ext) = m.extensions().and_then(|e| e.get(ANISOTROPY)) {
                    (material.anisotropy, material.anisotropy_rotation) = anisotropy_factors(ext);
                    material.pbr |= material.anisotropy > 0.0;
                    unsupported("an anisotropy texture (KHR_materials_anisotropy)", ext.get("anisotropyTexture").is_some());
                }
                // KHR_materials_transmission / KHR_materials_ior / KHR_materials_volume (glTF 2.0): glass, water and
                // ice. The transmission factor is how much of the opaque scene shows through, the IOR bends it, and
                // the volume's thickness and attenuation colour darken and tint it (Beer-Lambert, see
                // `Material::transmission_absorption`).
                if let Some(transmission) = m.transmission() {
                    let amount = transmission.transmission_factor().clamp(0.0, 1.0);
                    if amount > 0.0 {
                        let ior = m.ior().unwrap_or(1.5);
                        let mut thickness = 0.0;
                        let mut tint = Color::WHITE;
                        if let Some(volume) = m.volume() {
                            thickness = volume.thickness_factor().max(0.0);
                            let distance = volume.attenuation_distance();
                            let c = volume.attenuation_color();
                            // `attenuation_color` is the colour left after `distance` metres; the material stores it
                            // at `TRANSMISSION_TINT_DISTANCE`, so raise every channel to that ratio. An infinite
                            // distance (the glTF default) keeps white: no absorption.
                            let exponent = if distance.is_finite() && distance > 0.0 {
                                spark_types::material::TRANSMISSION_TINT_DISTANCE / distance
                            } else {
                                0.0
                            };
                            let channel = |v: f32| to_srgb(v.clamp(0.0, 1.0).powf(exponent));
                            tint = Color::rgb(channel(c[0]), channel(c[1]), channel(c[2]));
                            unsupported("a thickness texture (KHR_materials_volume)", volume.thickness_texture().is_some());
                        }
                        // This is already a glTF PBR base (roughnessFactor defaults to 1). Do not apply
                        // with_transmission's sharp-glass preset for plain, non-PBR Spark materials.
                        material.pbr = true;
                        material = material.with_transmission(amount, ior, thickness, tint);
                        unsupported("a transmission texture (KHR_materials_transmission)", transmission.transmission_texture().is_some());
                    }
                }
                // KHR_materials_diffuse_transmission + KHR_materials_volume (translucent sheets: leaves, wax, skin):
                // the transmission factor is how much light scatters through, its colour the tint, and the volume
                // gives the thickness the light crosses and the distance over which it is absorbed. Textures are not
                // read, like the clear coat ones; the factors carry the look.
                let mut scattered = 0.0;
                let mut tint = None;
                if let Some(dt) = m.extensions().and_then(|e| e.get("KHR_materials_diffuse_transmission")) {
                    scattered = dt.get("diffuseTransmissionFactor").and_then(|v| v.as_f64()).map_or(0.0, |v| v as f32).clamp(0.0, 1.0);
                    if let Some(c) = dt.get("diffuseTransmissionColorFactor").and_then(|v| v.as_array()).filter(|c| c.len() >= 3) {
                        let channel = |i: usize| c.get(i).and_then(|v| v.as_f64()).map_or(1.0, |v| v as f32);
                        tint = Some(Color::rgb(to_srgb(channel(0)), to_srgb(channel(1)), to_srgb(channel(2))));
                    }
                    unsupported(
                        "a diffuse transmission texture (KHR_materials_diffuse_transmission)",
                        ["diffuseTransmissionTexture", "diffuseTransmissionColorTexture"].iter().any(|k| dt.get(*k).is_some()),
                    );
                }
                let mut thickness = material.subsurface_thickness;
                let mut radius = material.subsurface_radius;
                // The volume is parsed by the gltf crate (the `KHR_materials_volume` feature the glass import turned
                // on), so it is read through `m.volume()`: it no longer appears among the raw extensions.
                if let Some(vol) = m.volume() {
                    thickness = vol.thickness_factor();
                    let d = vol.attenuation_distance();
                    if d.is_finite() && d > 0.0 {
                        radius = d;
                    }
                    let c = vol.attenuation_color();
                    if c != [1.0, 1.0, 1.0] {
                        tint = Some(Color::rgb(to_srgb(c[0]), to_srgb(c[1]), to_srgb(c[2])));
                    }
                }
                if scattered > 0.0 {
                    // A scattering material is shaded with PBR: the wrapped diffuse and the transmission term live
                    // there, like clear coat and sheen.
                    let color = tint.unwrap_or(material.subsurface_color);
                    material = material.with_subsurface(scattered, color, radius).with_subsurface_thickness(thickness);
                }
                if let Some(info) = m.normal_texture() {
                    match image(info.texture().source().index(), assets) {
                        Ok(id) => material.normal_map = Some(id),
                        Err(e) => log::warn!("{}: {e}", model.name),
                    }
                }
                let mut morph_targets = Vec::new();
                for source in p.morph_targets() {
                    let deltas = |accessor: Option<gltf::Accessor>| -> Result<Vec<[f32; 3]>, String> {
                        let Some(accessor) = accessor else { return Ok(Vec::new()) };
                        let deltas: Vec<[f32; 3]> =
                            read::floats(accessor, count, get).ok_or_else(|| err("morph target displacement could not be read".into()))?;
                        if deltas.iter().flatten().any(|v| !v.is_finite()) {
                            return Err(err("morph target has invalid displacement data".into()));
                        }
                        Ok(deltas)
                    };
                    let target = MorphTarget {
                        name: String::new(),
                        positions: deltas(source.positions())?,
                        normals: deltas(source.normals())?,
                        tangents: deltas(source.tangents())?,
                    };
                    morph_targets.push(target);
                }
                let mesh_id = assets.add_mesh(MeshData::new(vertices, indices));
                if let Some(uv2) = uv2 {
                    assets.set_mesh_uv2(mesh_id, uv2);
                }
                if !sheen_uvs.is_empty()
                    && let Some(streams) = streams.as_deref_mut()
                {
                    streams.insert(mesh_id, sheen_uvs.into_boxed_slice());
                }
                prims.push(Primitive { mesh: mesh_id, material, skin, morph_targets, lod: Vec::new() });
            }
            if let Some(first) = prims.first()
                && prims.iter().any(|primitive| primitive.morph_targets.len() != first.morph_targets.len())
            {
                return Err(err("mesh primitives have different morph target counts".into()));
            }
            model.meshes.push(prims);
        }

        for node in gltf.nodes() {
            let (t, r, s) = node.transform().decomposed();
            model.nodes.push(ModelNode {
                name: node.name().map(str::to_owned).unwrap_or_else(|| format!("node{}", node.index())),
                parent: None,
                children: node.children().map(|c| c.index()).collect(),
                translation: Vec3::from_array(t),
                // A zero (or broken) quaternion in the file is no rotation, not NaN.
                rotation: unit_quat(Quat::from_array(r)),
                scale: Vec3::from_array(s),
                mesh: node.mesh().map(|m| m.index()),
                skin: node.skin().map(|s| s.index()),
                morph_weights: node.weights().or_else(|| node.mesh().and_then(|mesh| mesh.weights())).unwrap_or(&[]).to_vec(),
            });
        }
        for i in 0..model.nodes.len() {
            let node = &model.nodes[i];
            let count = node.mesh.and_then(|m| model.meshes.get(m)).and_then(|parts| parts.first()).map_or(0, |p| p.morph_targets.len());
            if (!node.morph_weights.is_empty() && node.morph_weights.len() != count)
                || node.morph_weights.iter().any(|weight| !weight.is_finite())
            {
                return Err(err(format!("node '{}' has invalid morph weights", node.name)));
            }
            for c in model.nodes[i].children.clone() {
                if let Some(n) = model.nodes.get_mut(c) {
                    n.parent = Some(i);
                }
            }
        }
        check_tree(&model.nodes).map_err(err)?;
        model.roots = match gltf.default_scene().or_else(|| gltf.scenes().next()) {
            Some(scene) => scene.nodes().map(|n| n.index()).collect(),
            None => (0..model.nodes.len()).filter(|&i| model.nodes[i].parent.is_none()).collect(),
        };

        for skin in gltf.skins() {
            checkpoint()?;
            let joints: Vec<usize> = skin.joints().map(|j| j.index()).collect();
            let inverse_bind: Vec<Mat4> = match skin.reader(get).read_inverse_bind_matrices() {
                Some(m) => m.map(|c| Mat4::from_cols_array_2d(&c)).collect(),
                None => vec![Mat4::IDENTITY; joints.len()],
            };
            model.skins.push(Skin { joints, inverse_bind });
        }

        for (ai, anim) in gltf.animations().enumerate() {
            let mut clip = Clip {
                name: anim.name().map(str::to_owned).unwrap_or_else(|| format!("animation{ai}")),
                duration: 0.0,
                channels: Vec::new(),
                morph_channels: Vec::new(),
            };
            for ch in anim.channels() {
                checkpoint()?;
                let r = ch.reader(get);
                let (Some(inputs), Some(outputs)) = (r.read_inputs(), r.read_outputs()) else { continue };
                use gltf::animation::util::ReadOutputs;
                let interpolation = match ch.sampler().interpolation() {
                    gltf::animation::Interpolation::Step => Interpolation::Step,
                    gltf::animation::Interpolation::Linear => Interpolation::Linear,
                    gltf::animation::Interpolation::CubicSpline => Interpolation::Cubic,
                };
                let times: Vec<f32> = inputs.collect();
                let need = if interpolation == Interpolation::Cubic { times.len() * 3 } else { times.len() };
                let node = ch.target().node().index();
                if let ReadOutputs::MorphTargetWeights(weights) = outputs {
                    let count = model.nodes[node]
                        .mesh
                        .and_then(|m| model.meshes.get(m))
                        .and_then(|p| p.first())
                        .map_or(0, |p| p.morph_targets.len());
                    let values: Vec<f32> = weights.into_f32().collect();
                    if times.is_empty()
                        || times.iter().any(|v| !v.is_finite() || *v < 0.0)
                        || times.windows(2).any(|pair| pair[0] >= pair[1])
                        || count == 0
                        || values.len() != need.saturating_mul(count)
                        || values.iter().any(|v| !v.is_finite())
                    {
                        return Err(err("animation has invalid morph weights".into()));
                    }
                    clip.duration = clip.duration.max(*times.last().unwrap_or(&0.0));
                    clip.morph_channels.push(MorphChannel { node, interpolation, times, values, count });
                    continue;
                }
                let (property, values): (Property, Vec<Vec4>) = match outputs {
                    ReadOutputs::Translations(v) => (Property::Translation, v.map(|p| Vec3::from_array(p).extend(0.0)).collect()),
                    ReadOutputs::Scales(v) => (Property::Scale, v.map(|p| Vec3::from_array(p).extend(0.0)).collect()),
                    ReadOutputs::Rotations(v) => (Property::Rotation, v.into_f32().map(Vec4::from_array).collect()),
                    ReadOutputs::MorphTargetWeights(_) => unreachable!(),
                };
                if times.is_empty() || values.len() < need {
                    continue;
                }
                clip.duration = clip.duration.max(*times.last().unwrap_or(&0.0));
                clip.channels.push(Channel { node, property, interpolation, times, values });
            }
            model.clips.push(clip);
        }

        if gltf.scenes().len() > 1 {
            let names: Vec<_> = gltf.scenes().map(|s| s.name().map_or_else(|| format!("scene {}", s.index()), str::to_owned)).collect();
            log::info!("{}: the file has {} scenes ({}); its default one is used", model.name, names.len(), names.join(", "));
        }
        if gltf.as_json().extensions_used.iter().any(|e| e == LIGHTS) {
            log::warn!("{}: lights inside a model are not imported; add them to the scene", model.name);
        }

        // Bind-pose bounds (skinned meshes use their own vertex positions, like most viewers).
        let mut shown = vec![false; model.nodes.len()];
        let mut stack = model.roots.clone();
        while let Some(i) = stack.pop() {
            if let Some(seen) = shown.get_mut(i).filter(|seen| !**seen) {
                *seen = true;
                stack.extend(&model.nodes[i].children);
            }
        }
        for (i, n) in model.nodes.iter().enumerate().filter(|(i, _)| shown[*i]) {
            if let Some(m) = n.mesh {
                let matrix = if n.skin.is_some() { Mat4::IDENTITY } else { model.node_matrix(i) };
                for p in &model.meshes[m] {
                    model.bounds = model.bounds.union(&assets.mesh_bounds(p.mesh).transform(&matrix));
                }
            }
        }
        model.dependencies = dependencies;
        Ok(model)
    }
}

/// Required extensions Spark reads itself; the glTF reader would refuse the file for them. Lights are left out with a
/// warning: Blender requires them in every file that has one, and the model is whole without them.
const READ_HERE: &[&str] = &[SHEEN, TEXTURE_TRANSFORM, read::QUANTIZATION, EMISSIVE_STRENGTH, ANISOTROPY, IRIDESCENCE, WEBP, LIGHTS];
const LIGHTS: &str = "KHR_lights_punctual";
pub(crate) const EMISSIVE_STRENGTH: &str = "KHR_materials_emissive_strength";
pub(crate) const IRIDESCENCE: &str = "KHR_materials_iridescence";
pub(crate) const ANISOTROPY: &str = "KHR_materials_anisotropy";
const WEBP: &str = "EXT_texture_webp";
const BASISU: &str = "KHR_texture_basisu";

/// Whether a model that requires extension `name` can be read.
pub(crate) fn understands(name: &str) -> bool {
    READ_HERE.contains(&name) || gltf::json::extensions::ENABLED_EXTENSIONS.contains(&name)
}

/// Takes out what the glTF reader does not know but Spark does, and points every texture at an image Spark can decode.
pub(crate) fn prepare_document(json: &mut gltf::json::Root) -> Result<(), String> {
    prepare_textures(&mut json.textures)?;
    json.extensions_required.retain(|e| !READ_HERE.contains(&e.as_str()));
    if let Some(name) = json.extensions_required.iter().find(|e| !understands(e)) {
        let hint = match name.as_str() {
            BASISU => ": export the textures as PNG, JPEG or WebP",
            "KHR_draco_mesh_compression" | "EXT_meshopt_compression" => ": export without mesh compression",
            _ => "",
        };
        return Err(format!("the file requires the glTF extension {name}, which Spark does not read{hint}"));
    }
    Ok(())
}

/// A texture may name its image only inside an extension.
pub(crate) fn prepare_textures(textures: &mut [gltf::json::Texture]) -> Result<(), String> {
    for (index, texture) in textures.iter_mut().enumerate() {
        if texture.source.value() != u32::MAX as usize {
            continue;
        }
        let others = texture.extensions.as_ref().map(|e| &e.others);
        let webp =
            others.and_then(|e| e.get(WEBP)).and_then(|e| e.get("source")).and_then(|v| v.as_u64()).and_then(|v| u32::try_from(v).ok());
        match webp {
            Some(image) => texture.source = gltf::json::Index::new(image),
            None if others.is_some_and(|e| e.contains_key(BASISU)) => {
                return Err(format!("texture {index} exists only as {BASISU}, which Spark does not read: export PNG, JPEG or WebP"));
            }
            None => return Err(format!("texture {index} has no image")),
        }
    }
    Ok(())
}

fn emissive_strength(extension: Option<&gltf::json::Value>) -> f32 {
    let strength = extension.and_then(|e| e.get("emissiveStrength")).and_then(|v| v.as_f64());
    strength.map_or(1.0, |v| v as f32).clamp(0.0, 1e4)
}

fn anisotropy_factors(ext: &gltf::json::Value) -> (f32, f32) {
    let factor = |key: &str| ext.get(key).and_then(|v| v.as_f64()).map_or(0.0, |v| v as f32);
    (factor("anisotropyStrength").clamp(0.0, 1.0), factor("anisotropyRotation") % std::f32::consts::TAU)
}

/// Shared by the source loader and cache validator. Both factors default to zero in glTF.
pub(crate) fn clearcoat_factors(coat: &gltf::json::Value) -> (f32, f32) {
    let factor = |key: &str| coat.get(key).and_then(|v| v.as_f64()).map_or(0.0, |v| (v as f32).clamp(0.0, 1.0));
    (factor("clearcoatFactor"), factor("clearcoatRoughnessFactor"))
}

/// The images an ORM map is made of: metallic-roughness, and occlusion with the bits of its strength.
type OrmKey = (Option<usize>, Option<(usize, u32)>);

/// One map with R = occlusion, G = roughness, B = metallic out of the glTF textures (either may be missing; they may have
/// different sizes, then the larger one decides).
fn pack_orm(assets: &mut dyn AssetSink, mr: Option<TextureId>, ao: Option<(TextureId, f32)>) -> Result<TextureId, String> {
    let get = |t: TextureId| assets.texture(t).filter(|i| i.width > 0 && i.height > 0).ok_or("empty texture");
    let mr = mr.map(get).transpose()?;
    let ao = match ao {
        Some((t, s)) => Some((get(t)?, s.clamp(0.0, 1.0))),
        None => None,
    };
    let (w, h) = [mr, ao.map(|a| a.0)].into_iter().flatten().fold((1, 1), |(w, h), i| (w.max(i.width), h.max(i.height)));
    let at = |i: &ImageData, x: u32, y: u32| i.pixel(x * i.width / w, y * i.height / h);
    let mut pixels = Vec::with_capacity(ImageData::byte_len(w, h).unwrap_or(0));
    for y in 0..h {
        for x in 0..w {
            let occlusion = match ao {
                Some((i, s)) => (255.0 * (1.0 + s * (f32::from(at(i, x, y)[0]) / 255.0 - 1.0))).round() as u8,
                None => 255,
            };
            let [_, rough, metal, _] = mr.map_or([255; 4], |i| at(i, x, y));
            pixels.extend([occlusion, rough, metal, 255]);
        }
    }
    let packed = ImageData::try_new(w, h, pixels)?;
    Ok(assets.add_texture(packed))
}

fn to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// Like [`to_srgb`] for light brighter than white.
fn to_srgb_bright(c: f32) -> f32 {
    if c <= 1.0 { to_srgb(c) } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

fn smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut n = vec![Vec3::ZERO; positions.len()];
    for t in indices.as_chunks::<3>().0 {
        let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
        if a >= n.len() || b >= n.len() || c >= n.len() {
            continue;
        }
        let (pa, pb, pc) = (Vec3::from(positions[a]), Vec3::from(positions[b]), Vec3::from(positions[c]));
        let f = (pb - pa).cross(pc - pa);
        n[a] += f;
        n[b] += f;
        n[c] += f;
    }
    n.into_iter().map(|v| v.normalize_or(Vec3::Y).to_array()).collect()
}

/// Reads an external file or a `data:...;base64,` URI.
pub(crate) fn read_uri(owner: &Path, uri: &str, dependencies: &mut BTreeMap<String, [u8; 32]>) -> Result<Vec<u8>, String> {
    if uri.starts_with("data:") {
        return decode_data_uri(uri);
    }
    let rel = external_model_path(uri)
        .ok_or_else(|| format!("refusing external file '{uri}': model files may only reference files next to / below the model"))?;
    let name = rel.to_string_lossy().replace('\\', "/");
    let bytes = spark_types::vfs::read_companion(owner, &name).inspect_err(|_| {
        dependencies.insert(name.clone(), UNREAD_DEPENDENCY);
    })?;
    let mut hash = spark_codecs::sha256::Sha256::new();
    hash.update(&bytes);
    dependencies.insert(name, hash.finalize());
    Ok(bytes)
}

/// A relative path that stays inside its base folder (no absolute paths, drive letters, URL
/// schemes or `..` climbing out). A downloaded model cannot read arbitrary files.
/// Resolves an external glTF URI within its model folder.
pub fn external_model_path(uri: &str) -> Option<std::path::PathBuf> {
    safe_relative(&percent_decode(uri))
}

fn safe_relative(uri: &str) -> Option<std::path::PathBuf> {
    use std::path::Component;
    // Any ':' (drive letters anywhere in the path, NTFS streams, URLs): PathBuf::push of C:x replaces the base on Windows.
    if uri.contains(':') || uri.contains('\0') || uri.starts_with('/') || uri.starts_with('\\') {
        return None;
    }
    let mut out = std::path::PathBuf::new();
    for c in Path::new(&uri.replace('\\', "/")).components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 3 <= b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn decode_data_uri(uri: &str) -> Result<Vec<u8>, String> {
    let (_, data) = uri.strip_prefix("data:").and_then(|rest| rest.split_once(";base64,")).ok_or("unsupported data URI")?;
    base64_decode(data).ok_or_else(|| "bad base64 data".into())
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

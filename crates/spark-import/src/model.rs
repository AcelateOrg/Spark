//! 3D models: glTF 2.0 (`.glb` / `.gltf`) loading - meshes, base-color materials, the node hierarchy,
//! skins and animation clips. Spawning and playback live in `spark_anim`.

use std::collections::BTreeMap;
use std::path::Path;

use glam::{Mat4, Quat, Vec3, Vec4};

use crate::sink::AssetSink;
use spark_types::Color;
use spark_types::material::Material;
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

    /// Loads a `.glb` / `.gltf` file, adding its meshes and textures to `assets`.
    pub fn load(path: &Path, assets: &mut dyn AssetSink) -> Result<Self, String> {
        let err = |e: String| format!("cannot load model '{}': {e}", path.display());
        let bytes = spark_types::vfs::read(path).map_err(err)?;
        Self::load_bytes(path, &bytes, assets)
    }

    /// Like [`ModelData::load`] for file contents already in memory. `path` selects the format (`.fbx`, otherwise glTF),
    /// names the model and is the folder external files (textures, `.bin`) are looked up in. Malformed data gives
    /// `Err`, never a panic.
    pub fn load_bytes(path: &Path, bytes: &[u8], assets: &mut dyn AssetSink) -> Result<Self, String> {
        Self::load_bytes_cancellable(path, bytes, assets, &|| false)
    }

    pub(crate) fn load_bytes_cancellable(
        path: &Path,
        bytes: &[u8],
        assets: &mut dyn AssetSink,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        let err = |e: String| format!("cannot load model '{}': {e}", path.display());
        if cancelled() {
            return Err("model loading cancelled".into());
        }
        if path.extension().map(|e| e.eq_ignore_ascii_case("fbx")).unwrap_or(false) {
            return crate::fbx::load(path, bytes, assets);
        }
        // The `gltf` crate (1.4) panics on some malformed accessors (size asserts, arithmetic overflow, `unreachable!`),
        // so a bad file must not take the game down: turn any panic inside the glTF reader into an error.
        // `caught` also tells the app's panic hook that this panic is not fatal (no error box, no crash log).
        spark_types::panics::caught(|| Self::load_gltf(path, bytes, assets, cancelled))
            .unwrap_or_else(|_| Err(err("malformed glTF data (the glTF reader rejected it)".into())))
    }

    fn load_gltf(path: &Path, bytes: &[u8], assets: &mut dyn AssetSink, cancelled: &dyn Fn() -> bool) -> Result<Self, String> {
        let err = |e: String| format!("cannot load model '{}': {e}", path.display());
        let checkpoint = || if cancelled() { Err("model loading cancelled".to_owned()) } else { Ok(()) };
        // gltf-json does not list sheen among its typed extensions. Spark owns its validation;
        // keep the reader's full validation for everything else, including other required extensions.
        let mut gltf = gltf::Gltf::from_slice_without_validation(bytes).map_err(|e| err(e.to_string()))?;
        let mut json = gltf.document.into_json();
        let sheen_required = json.extensions_required.iter().any(|e| e == SHEEN);
        let transform_required = json.extensions_required.iter().any(|e| e == TEXTURE_TRANSFORM);
        json.extensions_required.retain(|e| e != SHEEN);
        gltf.document = gltf::Document::from_json(json).map_err(|e| err(e.to_string()))?;
        let dir = path.parent().unwrap_or(Path::new("."));
        let mut dependencies = BTreeMap::new();
        let mut buffers: Vec<Vec<u8>> = Vec::new();
        for b in gltf.buffers() {
            checkpoint()?;
            let data = match b.source() {
                gltf::buffer::Source::Bin => gltf.blob.clone().ok_or_else(|| err("missing GLB binary chunk".into()))?,
                gltf::buffer::Source::Uri(uri) => read_uri(dir, uri, &mut dependencies).map_err(err)?,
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
                gltf::image::Source::Uri { uri, .. } => read_uri(dir, uri, &mut dependencies)?,
            };
            let id = assets.add_texture(ImageData::decode(&data).map_err(|e| format!("image {index}: {e}"))?);
            images[index] = Some(id);
            Ok(id)
        };

        // Packed occlusion / roughness / metallic maps, by the images they are made of.
        let mut orm_cache: std::collections::HashMap<OrmKey, TextureId> = Default::default();
        let mut warned: Vec<String> = Vec::new();
        for mesh in gltf.meshes() {
            let mut prims = Vec::new();
            for p in mesh.primitives() {
                checkpoint()?;
                if p.mode() != gltf::mesh::Mode::Triangles {
                    log::warn!("{}: skipping non-triangle primitive", model.name);
                    continue;
                }
                let r = p.reader(get);
                let Some(positions) = r.read_positions() else { continue };
                let positions: Vec<[f32; 3]> = positions.collect();
                let uvs: Vec<[f32; 2]> =
                    r.read_tex_coords(0).map(|t| t.into_f32().collect()).unwrap_or_else(|| vec![[0.0, 0.0]; positions.len()]);
                let mut indices: Vec<u32> =
                    r.read_indices().map(|i| i.into_u32().collect()).unwrap_or_else(|| (0..positions.len() as u32).collect());
                indices.truncate(indices.len() / 3 * 3);
                if let Some(bad) = indices.iter().find(|&&i| i as usize >= positions.len()) {
                    return Err(err(format!("mesh index {bad} is out of range ({} vertices)", positions.len())));
                }
                let normals: Vec<[f32; 3]> = match r.read_normals() {
                    Some(n) => n.collect(),
                    None => smooth_normals(&positions, &indices),
                };
                let tangents: Vec<[f32; 4]> = r.read_tangents().map(|values| values.collect()).unwrap_or_default();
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
                let skin = match (r.read_joints(0), r.read_weights(0)) {
                    (Some(j), Some(w)) => {
                        let joints: Vec<[u16; 4]> = j.into_u16().collect();
                        let weights: Vec<[f32; 4]> = w
                            .into_f32()
                            .map(|w| {
                                let s = w[0] + w[1] + w[2] + w[3];
                                if s > 0.0 { w.map(|x| x / s) } else { [1.0, 0.0, 0.0, 0.0] }
                            })
                            .collect();
                        (joints.len() == positions.len() && weights.len() == positions.len()).then_some(SkinWeights { joints, weights })
                    }
                    _ => None,
                };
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
                        let e = m.emissive_factor();
                        Color::rgb(to_srgb(e[0]), to_srgb(e[1]), to_srgb(e[2]))
                    },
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
                unsupported(
                    "a second UV set (TEXCOORD_1)",
                    [
                        pbr.base_color_texture().map(|t| t.tex_coord()),
                        pbr.metallic_roughness_texture().map(|t| t.tex_coord()),
                        m.normal_texture().map(|t| t.tex_coord()),
                        m.occlusion_texture().map(|t| t.tex_coord()),
                        m.emissive_texture().map(|t| t.tex_coord()),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|set| set != 0),
                );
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
                if let Some(ext) = m.extensions().and_then(|e| e.get(SHEEN))
                    && let Some(sheen) = Sheen::read(ext, m.unlit() || m.pbr_specular_glossiness().is_some()).map_err(err)?
                {
                    material = material.with_sheen_color(sheen.color(), sheen.sheen_roughness_factor);
                    let mut map = |info: Option<SheenTexture>| -> Result<Option<TextureId>, String> {
                        let Some(info) = info else { return Ok(None) };
                        if let Some(notice) = info.uv_fallback(sheen_required, transform_required)? {
                            unsupported(&notice, true);
                        }
                        let tex = gltf
                            .as_json()
                            .textures
                            .get(info.index as usize)
                            .ok_or_else(|| format!("{SHEEN}: invalid texture index {}", info.index))?;
                        match image(tex.source.value(), assets) {
                            Ok(id) => Ok(Some(id)),
                            Err(e) if sheen_required => Err(format!("{SHEEN}: {e}")),
                            Err(e) => {
                                log::warn!("{}: {SHEEN}: {e}", model.name);
                                Ok(None)
                            }
                        }
                    };
                    material.sheen_color_map = map(sheen.sheen_color_texture).map_err(err)?;
                    material.sheen_roughness_map = map(sheen.sheen_roughness_texture).map_err(err)?;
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
                for (source, (positions_delta, normals_delta, tangents_delta)) in p.morph_targets().zip(r.read_morph_targets()) {
                    if (source.positions().is_some() && positions_delta.is_none())
                        || (source.normals().is_some() && normals_delta.is_none())
                        || (source.tangents().is_some() && tangents_delta.is_none())
                    {
                        return Err(err("morph target displacement could not be read".into()));
                    }
                    let target = MorphTarget {
                        positions: positions_delta.map(Iterator::collect).unwrap_or_default(),
                        normals: normals_delta.map(Iterator::collect).unwrap_or_default(),
                        tangents: tangents_delta.map(Iterator::collect).unwrap_or_default(),
                    };
                    for data in [&target.positions, &target.normals, &target.tangents] {
                        if (!data.is_empty() && data.len() != positions.len()) || data.iter().flatten().any(|v| !v.is_finite()) {
                            return Err(err("morph target has invalid displacement data".into()));
                        }
                    }
                    morph_targets.push(target);
                }
                let mesh_id = assets.add_mesh(MeshData::new(vertices, indices));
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

        // Bind-pose bounds (skinned meshes use their own vertex positions, like most viewers).
        for (i, n) in model.nodes.iter().enumerate() {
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

pub(crate) const SHEEN: &str = "KHR_materials_sheen";
pub(crate) const TEXTURE_TRANSFORM: &str = "KHR_texture_transform";

#[derive(Default, serde::Deserialize)]
struct SheenTextureExtensions {
    #[serde(rename = "KHR_texture_transform")]
    transform: Option<serde::de::IgnoredAny>,
}

/// Extension fields are untyped in gltf-json. Deserialize the index as a checked u32
/// rather than truncating an oversized JSON index to a different texture.
#[derive(serde::Deserialize)]
pub(crate) struct SheenTexture {
    pub index: u32,
    #[serde(default, rename = "texCoord")]
    tex_coord: u32,
    #[serde(default)]
    extensions: SheenTextureExtensions,
}

impl SheenTexture {
    /// An optional transform may explicitly supply *different* source UVs. When
    /// ignoring that extension the outer textureInfo.texCoord remains the fallback.
    /// Keep cold imports and previously cooked assets on the same rules.
    pub fn uv_fallback(&self, sheen_required: bool, transform_required: bool) -> Result<Option<String>, String> {
        let transformed = self.extensions.transform.is_some();
        if transformed && transform_required {
            return Err(format!("{SHEEN} requires unsupported {TEXTURE_TRANSFORM}"));
        }
        if self.tex_coord != 0 && sheen_required {
            return Err(format!("{SHEEN} requires unsupported TEXCOORD_{}", self.tex_coord));
        }
        let feature = match (self.tex_coord, transformed) {
            (0, false) => return Ok(None),
            (0, true) => TEXTURE_TRANSFORM.to_string(),
            (set, false) => format!("TEXCOORD_{set}"),
            (set, true) => format!("TEXCOORD_{set} with {TEXTURE_TRANSFORM}"),
        };
        Ok(Some(format!("{feature} on {SHEEN} (using TEXCOORD_0)")))
    }
}

#[derive(Default, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Sheen {
    sheen_color_factor: [f32; 3],
    pub sheen_color_texture: Option<SheenTexture>,
    pub sheen_roughness_factor: f32,
    pub sheen_roughness_texture: Option<SheenTexture>,
}

impl Sheen {
    pub fn read(ext: &gltf::json::Value, incompatible: bool) -> Result<Option<Self>, String> {
        if incompatible {
            return Err(format!("{SHEEN} cannot be combined with unlit or specular-glossiness"));
        }
        let sheen: Self = serde::Deserialize::deserialize(ext).map_err(|e| format!("invalid {SHEEN}: {e}"))?;
        if !sheen.sheen_color_factor.iter().chain([&sheen.sheen_roughness_factor]).all(|v| (0.0..=1.0).contains(v)) {
            return Err(format!("{SHEEN}: factors must be in 0..1"));
        }
        // The glTF default is black even with a color texture. Keep the original shader
        // and avoid decoding maps that cannot affect any pixel.
        Ok((sheen.sheen_color_factor != [0.0; 3]).then_some(sheen))
    }

    pub fn color(&self) -> Color {
        let [r, g, b] = self.sheen_color_factor.map(to_srgb);
        Color::rgb(r, g, b)
    }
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
fn read_uri(dir: &Path, uri: &str, dependencies: &mut BTreeMap<String, [u8; 32]>) -> Result<Vec<u8>, String> {
    if let Some(rest) = uri.strip_prefix("data:") {
        let (_, data) = rest.split_once(";base64,").ok_or("unsupported data URI")?;
        return base64_decode(data).ok_or_else(|| "bad base64 data".into());
    }
    let rel = external_model_path(uri)
        .ok_or_else(|| format!("refusing external file '{uri}': model files may only reference files next to / below the model"))?;
    let name = rel.to_string_lossy().replace('\\', "/");
    let bytes = spark_types::vfs::read(&dir.join(&rel)).inspect_err(|_| {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_sandbox() {
        assert_eq!(safe_relative("textures/a.png").unwrap(), std::path::PathBuf::from("textures/a.png"));
        assert_eq!(safe_relative("./x/../b.bin").unwrap(), std::path::PathBuf::from("b.bin"));
        for bad in [
            "../secret.txt",
            "/etc/passwd",
            "C:/Windows/win.ini",
            "a/../../b",
            "http://x/y.png",
            "\\\\server\\share",
            "",
            "a/C:x.png",
            "tex/D:/y.png",
            "a.png:ads",
        ] {
            assert!(safe_relative(bad).is_none(), "{bad}");
        }
        assert_eq!(percent_decode("a%20b%20"), "a b ");
    }

    fn node(name: &str, parent: Option<usize>) -> ModelNode {
        ModelNode {
            name: name.into(),
            parent,
            children: Vec::new(),
            translation: Vec3::Y,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
            mesh: None,
            skin: None,
            morph_weights: Vec::new(),
        }
    }

    #[test]
    fn zero_quaternions_are_no_rotation() {
        assert_eq!(unit_quat(Quat::from_xyzw(0.0, 0.0, 0.0, 0.0)), Quat::IDENTITY);
        assert_eq!(unit_quat(Quat::from_xyzw(f32::NAN, 0.0, 0.0, 1.0)), Quat::IDENTITY);
        let q = unit_quat(Quat::from_xyzw(0.0, 2.0, 0.0, 0.0));
        assert!((q.length() - 1.0).abs() < 1e-6 && q.y > 0.99);
        let ch = Channel {
            node: 0,
            property: Property::Rotation,
            interpolation: Interpolation::Linear,
            times: vec![0.0, 1.0],
            values: vec![Vec4::ZERO, Vec4::ZERO],
        };
        assert!(ch.sample(0.5).is_finite());
    }

    #[test]
    fn deep_rigs_are_computed_and_cycles_refused() {
        // 300 bones in a chain: the matrix of the last one has all 300 steps of 1 m.
        let mut m = ModelData::default();
        for i in 0..300usize {
            m.nodes.push(node("b", i.checked_sub(1)));
        }
        assert!(check_tree(&m.nodes).is_ok());
        assert!((m.node_matrix(299).w_axis.y - 300.0).abs() < 1e-2, "{}", m.node_matrix(299).w_axis.y);
        m.nodes[0].parent = Some(299);
        assert!(check_tree(&m.nodes).unwrap_err().contains("own ancestor"));
        assert!(m.node_matrix(10).is_finite(), "a walk over a cycle still ends");
    }

    #[test]
    fn base64() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(percent_decode("a%20b.bin"), "a b.bin");
    }

    #[test]
    fn channel_sampling() {
        let ch = Channel {
            node: 0,
            property: Property::Translation,
            interpolation: Interpolation::Linear,
            times: vec![0.0, 1.0, 2.0],
            values: vec![Vec4::ZERO, Vec4::new(2.0, 0.0, 0.0, 0.0), Vec4::new(2.0, 4.0, 0.0, 0.0)],
        };
        assert_eq!(ch.sample(0.5).x, 1.0);
        assert_eq!(ch.sample(1.5).y, 2.0);
        assert_eq!(ch.sample(9.0).y, 4.0);
        assert_eq!(ch.sample(-1.0).x, 0.0);
    }

    #[test]
    fn humanoid_retarget_maps_sides_scales_and_converts_parent_axes() {
        let mut arm = node("mixamorig:LeftArm", Some(0));
        arm.translation = Vec3::X;
        let mut rig = node("root", None);
        rig.rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let mut target_arm = node("upper_arm.L", Some(0));
        target_arm.translation = Vec3::X * 2.0;
        let source = ModelData {
            nodes: vec![node("root", None), arm],
            clips: vec![Clip {
                name: "reach".into(),
                duration: 1.0,
                morph_channels: vec![],
                channels: vec![
                    Channel {
                        node: 1,
                        property: Property::Translation,
                        interpolation: Interpolation::Cubic,
                        times: vec![0.0],
                        values: vec![Vec4::X, Vec4::X * 2.0, Vec4::Y],
                    },
                    Channel {
                        node: 1,
                        property: Property::Rotation,
                        interpolation: Interpolation::Linear,
                        times: vec![0.0],
                        values: vec![Quat::from_rotation_x(0.4).into()],
                    },
                ],
            }],
            ..Default::default()
        };
        let mut target = ModelData { nodes: vec![rig, target_arm], ..Default::default() };
        let clip = target.retarget_humanoid(&source, "reach", "copy", &BTreeMap::new()).unwrap();
        assert_eq!(clip.channels[0].node, 1);
        assert!(clip.channels[0].values[0].abs_diff_eq(-2.0 * Vec4::Y, 1e-5));
        assert!(clip.channels[0].values[1].abs_diff_eq(2.0 * (Vec4::X - Vec4::Y), 1e-5));
        let q = Quat::from_vec4(clip.channels[1].values[0]);
        assert!(q.dot(Quat::from_rotation_y(-0.4)).abs() > 0.99999);
        target.nodes.push(node("LeftArm", Some(0)));
        assert!(target.retarget_humanoid(&source, "reach", "copy", &BTreeMap::new()).is_err());
    }

    #[test]
    fn humanoid_retarget_keeps_a_lean_on_the_same_side_under_mirrored_parents() {
        let nodes = vec![node("armature", None), node("root", Some(0)), node("spine", Some(1))];
        let lean = Channel {
            node: 2,
            property: Property::Rotation,
            interpolation: Interpolation::Linear,
            times: vec![0.0, 0.3],
            values: vec![Quat::IDENTITY.into(), Quat::from_rotation_z(0.5).into()],
        };
        let mut source = ModelData {
            nodes: nodes.clone(),
            clips: vec![Clip { name: "lean".into(), duration: 0.3, channels: vec![lean], morph_channels: vec![] }],
            ..Default::default()
        };
        let mut target = ModelData { nodes, ..Default::default() };
        // A rotated intermediate joint makes the order of reflection and rotation matter.
        target.nodes[1].rotation = Quat::from_rotation_y(0.4);
        let head = |rig: &ModelData, clip: &Clip| {
            let neck = Quat::from_vec4(clip.channels[0].sample(0.3)) * (Vec3::Y * 1.1);
            rig.nodes[0].scale * (rig.nodes[1].rotation * neck)
        };
        for (from, to) in [(1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
            source.nodes[0].scale.x = from;
            target.nodes[0].scale.x = to;
            let clip = target.retarget_humanoid(&source, "lean", "copy", &BTreeMap::new()).unwrap();
            assert!(head(&target, &clip).abs_diff_eq(head(&source, &source.clips[0]), 1e-5), "{from} -> {to}");
        }
    }

    #[test]
    fn retarget_transforms_bind_pose_and_cubic_tangents() {
        let mut from = node("arm", None);
        from.translation = Vec3::new(1.0, 2.0, 3.0);
        from.rotation = Quat::from_rotation_y(0.5);
        let mut to = node("limb", None);
        to.translation = Vec3::new(4.0, 5.0, 6.0);
        to.rotation = Quat::from_rotation_x(0.2);
        let source = ModelData {
            nodes: vec![from.clone()],
            clips: vec![Clip {
                name: "move".into(),
                duration: 1.0,
                morph_channels: Vec::new(),
                channels: vec![
                    Channel {
                        node: 0,
                        property: Property::Translation,
                        interpolation: Interpolation::Cubic,
                        times: vec![0.0],
                        values: vec![Vec4::X, from.translation.extend(0.0), Vec4::Y],
                    },
                    Channel {
                        node: 0,
                        property: Property::Rotation,
                        interpolation: Interpolation::Linear,
                        times: vec![0.0],
                        values: vec![from.rotation.into()],
                    },
                ],
            }],
            ..Default::default()
        };
        let target = ModelData { nodes: vec![to.clone()], ..Default::default() };
        let mapping = BTreeMap::from([("arm".into(), "limb".into())]);
        let clip = target.retarget_clip(&source, "move", "copy", &mapping, 2.0).unwrap();
        assert_eq!(clip.channels[0].values[0], Vec4::X * 2.0);
        assert_eq!(clip.channels[0].values[1], to.translation.extend(0.0));
        assert_eq!(clip.channels[0].values[2], Vec4::Y * 2.0);
        assert!(Quat::from_vec4(clip.channels[1].values[0]).dot(to.rotation).abs() > 0.99999);
        assert!(target.retarget_clip(&source, "move", "copy", &BTreeMap::new(), 1.0).is_err());
        assert!(target.retarget_clip(&source, "move", "copy", &mapping, 0.0).is_err());
    }
}

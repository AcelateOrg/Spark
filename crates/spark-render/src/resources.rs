//! GPU-side resources owned by the renderer (meshes, textures, targets, shadow maps) and per-frame draw records.

use std::collections::HashMap;

use spark_core::{ShaderKind, TextureId, Vec3};

use crate::consts::*;
use crate::uniforms::*;

pub(crate) struct GpuMesh {
    pub(crate) vertices: wgpu::Buffer,
    /// Only rigid meshes with a non-default fabric UV accessor allocate this stream.
    pub(crate) sheen_uvs: Option<wgpu::Buffer>,
    pub(crate) indices: wgpu::Buffer,
    pub(crate) index_count: u32,
    /// Built only for compatible terrain; invalidated on in-place mesh edits.
    pub(crate) grid: Option<Box<crate::meshlet_lod::Grid>>,
    pub(crate) vertex_count: usize,
    /// Whether an authored vertex can cut a hole in a caster. Updated on same-size edits too.
    pub(crate) has_alpha: bool,
    /// `Assets::mesh_version` when uploaded.
    pub(crate) version: u64,
}

/// Cube texture on the GPU: the sky or one of the IBL maps (full mip chain where the map has one).
pub(crate) struct GpuCube {
    pub(crate) view: wgpu::TextureView,
    pub(crate) mips: u32,
}

pub(crate) struct GpuTexture {
    /// True for coverage below one or an imported chain whose mip levels may carry coverage.
    pub(crate) has_alpha: bool,
    pub(crate) texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
    pub(crate) nearest: wgpu::BindGroup,
    pub(crate) linear: wgpu::BindGroup,
    pub(crate) nearest_clamp: wgpu::BindGroup,
    pub(crate) linear_clamp: wgpu::BindGroup,
    /// Why this texture is uncompressed pixels instead of its imported block chain (the device cannot sample BC
    /// formats); None when it is uploaded as imported. Reported by Renderer::uncompressed_fallbacks.
    pub(crate) fallback: Option<&'static str>,
}

/// A shader on the GPU: module, its `Params` buffer + resources, pipelines per output format.
pub(crate) struct GpuShader {
    pub(crate) name: String,
    pub(crate) kind: ShaderKind,
    pub(crate) version: u64,
    /// `None` when the GPU rejected it (logged once; the default shader is used instead).
    pub(crate) module: Option<wgpu::ShaderModule>,
    pub(crate) pipelines: HashMap<PipelineKey, Option<wgpu::RenderPipeline>>,
    /// Keep a rejected module (no key) or variant's actual diagnostic for callers without a logger.
    pub(crate) errors: Vec<(Option<PipelineKey>, String)>,
    pub(crate) params: wgpu::Buffer,
    pub(crate) resources: wgpu::BindGroup,
    pub(crate) textures: [Option<TextureId>; 2],
}

/// Which shader draws something.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) enum ShaderRef {
    Default,
    Copy,
    Asset(usize),
    /// Built-in post-processing effect.
    Fx(spark_core::shader::PostFxKind),
}

pub(crate) struct SceneTarget {
    pub(crate) size: (u32, u32),
    pub(crate) samples: u32,
    pub(crate) _color: wgpu::Texture,
    pub(crate) _depth: wgpu::Texture,
    /// Single-sample (resolved) scene image and depth: read by the post chain.
    pub(crate) color_view: wgpu::TextureView,
    pub(crate) depth_view: wgpu::TextureView,
    /// Multisampled color + depth when MSAA is on (rendered into, then resolved).
    pub(crate) msaa: Option<(wgpu::Texture, wgpu::TextureView, wgpu::Texture, wgpu::TextureView)>,
    /// Bind group reading the multisampled depth (depth resolve pass).
    pub(crate) depth_resolve: Option<wgpu::BindGroup>,
}

/// Sun shadow map.
pub(crate) struct ShadowMap {
    pub(crate) size: u32,
    pub(crate) _texture: wgpu::Texture,
    /// All cascades (sampled by surface shaders).
    pub(crate) view: wgpu::TextureView,
    /// One view per cascade (render targets).
    pub(crate) layers: Vec<wgpu::TextureView>,
}

/// Shadow cubes of point / spot lights: a depth array, six layers per slot.
pub(crate) struct LightShadowMap {
    pub(crate) size: u32,
    pub(crate) _texture: wgpu::Texture,
    /// All layers (sampled by surface shaders).
    pub(crate) view: wgpu::TextureView,
    /// One view per layer (render targets).
    pub(crate) layers: Vec<wgpu::TextureView>,
}

/// The light that owns a shadow slot. `fresh` = its cube was rendered for this position / range.
#[derive(Clone, Copy)]
pub(crate) struct LightSlot {
    pub(crate) id: spark_core::ObjectId,
    pub(crate) position: Vec3,
    pub(crate) range: f32,
    pub(crate) fresh: bool,
}

/// A light that asked for shadows this frame (`collect_lights`): its entry in the frame's light list.
pub(crate) struct ShadowRequest {
    pub(crate) distance: f32,
    pub(crate) id: spark_core::ObjectId,
    pub(crate) position: Vec3,
    pub(crate) range: f32,
    pub(crate) light: usize,
}

/// Only the built-in surface uses its two shader texture slots for fabric maps.
pub(crate) type SheenMaps = [Option<TextureId>; 2];

/// One object to draw this frame (before sorting / batching).
pub(crate) struct Candidate {
    pub(crate) masked_shadow: bool,
    pub(crate) id: spark_core::ObjectId,
    pub(crate) uniform: ObjectUniform,
    /// The batch ([`BatchKey`]) this object belongs to, assigned once per frame: the opaque order sorts on it.
    pub(crate) batch: u32,
    pub(crate) shader: ShaderRef,
    pub(crate) variant: u8,
    pub(crate) mesh: usize,
    /// The instance whose own deformed vertices are drawn, when it is skinned.
    pub(crate) skin: Option<spark_core::ObjectId>,
    pub(crate) texture: Option<usize>,
    pub(crate) normal_map: Option<usize>,
    pub(crate) orm_map: Option<usize>,
    pub(crate) emissive_map: Option<usize>,
    pub(crate) sheen_maps: SheenMaps,
    /// View-space distance (transparent sorting).
    pub(crate) depth: f32,
    pub(crate) in_view: bool,
    /// Cascades of the sun shadow map it casts into (bit per cascade).
    pub(crate) caster: u8,
    /// Casts into the shadow cube of a light rendered this frame.
    pub(crate) light_caster: bool,
    /// World bounding sphere.
    pub(crate) center: Vec3,
    pub(crate) radius: f32,
    /// Local-space bounds: the GPU cull pass tests these corners against the frame's view-projection.
    pub(crate) bounds: spark_core::Aabb,
    pub(crate) triangles: u64,
}

/// Identity of one instanced draw: everything that must match for two objects to share a draw call. The opaque
/// order sorts on the id assigned to a key, so the comparator does not carry every material binding.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct BatchKey {
    pub(crate) shader: ShaderRef,
    pub(crate) variant: u8,
    pub(crate) mesh: usize,
    /// The skinned instance whose own deformed vertices the batch draws (each skinned draw is its own batch).
    pub(crate) skin: Option<spark_core::ObjectId>,
    pub(crate) texture: Option<usize>,
    pub(crate) normal_map: Option<usize>,
    pub(crate) orm_map: Option<usize>,
    pub(crate) emissive_map: Option<usize>,
    pub(crate) sheen_maps: SheenMaps,
}

/// Only depth batches use this bit. Surface variants have their own namespace.
pub(crate) const SHADOW_MASK: u8 = 1;

impl Candidate {
    /// Keep solid casters together even if their surface textures differ. Cutouts sample
    /// only the base texture; tint, tiling and cutoff are still per-instance uniforms.
    pub(crate) fn shadow_order(&self) -> (bool, Option<usize>, usize) {
        (self.masked_shadow, if self.masked_shadow { self.texture } else { None }, self.mesh)
    }

    pub(crate) fn shadow_key(&self) -> BatchKey {
        let (masked, texture, mesh) = self.shadow_order();
        BatchKey {
            shader: ShaderRef::Default,
            variant: if masked { SHADOW_MASK } else { 0 },
            mesh,
            skin: self.skin,
            texture,
            normal_map: None,
            orm_map: None,
            emissive_map: None,
            sheen_maps: [None; 2],
        }
    }
}

/// Consecutive objects drawn with one instanced draw call.
pub(crate) struct Batch3 {
    pub(crate) shader: ShaderRef,
    pub(crate) variant: u8,
    pub(crate) mesh: usize,
    /// The skinned instance whose deformed vertices this batch draws (each skinned draw is its own batch).
    pub(crate) skin: Option<spark_core::ObjectId>,
    pub(crate) texture: Option<usize>,
    pub(crate) normal_map: Option<usize>,
    pub(crate) orm_map: Option<usize>,
    pub(crate) emissive_map: Option<usize>,
    pub(crate) sheen_maps: SheenMaps,
    /// Visible-list index of the batch's first draw (`first_instance`); not an object slot.
    pub(crate) first: u32,
    pub(crate) count: u32,
    /// Which five-word block of the frame's indirect arguments this batch draws from.
    pub(crate) arg: u32,
    pub(crate) meshlet: Option<crate::meshlet_lod::Draw>,
}

/// Adds one instance of `key` to `batches`, starting a new batch when the run breaks (`break_run`: a cascade or a
/// light boundary), when the draw identity changes, or when the batch reached the instance limit of one draw.
/// Returns `true` when a batch was started; the caller builds the list of resident slots.
pub(crate) fn push_instance(batches: &mut Vec<Batch3>, key: BatchKey, first: u32, capacity: u32, break_run: bool) -> bool {
    if !break_run
        && let Some(last) = batches.last_mut()
        && last.can_extend(key, capacity)
    {
        last.count += 1;
        return false;
    }
    batches.push(Batch3::start(key, first));
    true
}

/// Bytes of one instance record: group 1 is bound as a flat `array<Object>`, so the binding limit is a record count.
pub(crate) const INSTANCE_RECORD_BYTES: u64 = size_of::<ObjectUniform>() as u64;

/// Bytes of the visible-index list (one u32 per instance record) for an object buffer of `record_bytes` bytes. The
/// vertex and shadow shaders read this list to map `instance_index` to the record the color or shadow pass draws.
pub(crate) fn visible_list_bytes(record_bytes: usize) -> usize {
    (record_bytes as u64 / INSTANCE_RECORD_BYTES).max(1) as usize * size_of::<u32>()
}

/// Stable error code of a frame whose instance records do not fit the storage binding.
pub(crate) const INSTANCE_BUDGET_CODE: &str = "SPK-1502";

/// Instances one storage draw may cover: the binding limit divided by the record size. Never 0, so a pathological
/// limit still draws one instance at a time instead of stalling.
pub(crate) fn instance_capacity(max_binding_bytes: u64) -> u32 {
    (max_binding_bytes / INSTANCE_RECORD_BYTES).clamp(1, u32::MAX as u64) as u32
}

/// Bytes the instance buffer may occupy: the binding limit rounded down to whole records. Growing past this makes
/// the group-1 storage binding larger than the device's `max_storage_buffer_binding_size`, so the bind group and every
/// draw using it are invalid.
pub(crate) fn instance_buffer_limit(max_binding_bytes: u64) -> usize {
    let bytes = u64::from(instance_capacity(max_binding_bytes)).saturating_mul(INSTANCE_RECORD_BYTES);
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

pub(crate) fn initial_object_capacity(binding: u64) -> usize {
    (64 * 1024).min(instance_buffer_limit(binding))
}

/// Only at a scene boundary. Preserve the boot allocation and leave room for the new level
/// to grow. The replacement is always smaller than the existing, device-validated binding.
pub(crate) fn reclaimed_capacity(current: usize, needed: usize, floor: usize) -> Option<usize> {
    (current > floor && needed <= current / 4).then(|| needed.next_power_of_two().max(floor))
}

/// Capacity (bytes) for an instance buffer that must hold `needed` bytes: the next power of two, so a growing frame
/// doubles the buffer instead of reallocating it every frame, clamped to `max` (the storage binding limit) so the
/// whole buffer always fits its one binding. `None` when the current one is big enough.
pub(crate) fn grown_capacity(current: usize, needed: usize, max: usize) -> Option<usize> {
    if needed <= current {
        return None;
    }
    let grown = needed.next_power_of_two();
    // A frame that needs more than `max` never gets here: `check_instance_budget` refuses it first.
    Some(if needed <= max { grown.min(max) } else { max })
}

/// Object storage, draw references and indirect arguments are separate bindings. Bounding the last
/// one at one argument per reference is conservative even when every draw has a different material.
pub(crate) fn check_scene_budget(objects: usize, indices: usize, binding: u64, gpu: bool) -> Result<(), String> {
    let objects = u32::try_from(objects).map_err(|_| format!("{INSTANCE_BUDGET_CODE}: more than u32::MAX drawable objects"))?;
    check_instance_budget(objects, binding)?;
    let stride = if gpu { INDIRECT_ARGS_BYTES } else { size_of::<u32>() as u64 };
    if indices as u64 > (binding / stride).min(u64::from(u32::MAX)) {
        return Err(format!(
            "{INSTANCE_BUDGET_CODE}: {indices} draw references need up to {stride} bytes each but the GPU binds at most {binding} bytes. Reduce visible objects or shadow casters."
        ));
    }
    Ok(())
}

/// Whether `records` instance records fit one storage binding of `max_binding_bytes` bytes.
pub(crate) fn instances_fit(records: u32, max_binding_bytes: u64) -> bool {
    u64::from(records).checked_mul(INSTANCE_RECORD_BYTES).is_some_and(|bytes| bytes <= max_binding_bytes)
}

/// All passes share one record per drawable object. Binding a larger array than the device supports
/// would be a validation error that draws nothing reliable. The renderer never uploads a partial frame.
pub(crate) fn check_instance_budget(records: u32, max_binding_bytes: u64) -> Result<(), String> {
    if instances_fit(records, max_binding_bytes) {
        return Ok(());
    }
    let max_records = instance_capacity(max_binding_bytes);
    Err(format!(
        "{INSTANCE_BUDGET_CODE}: this frame draws {records} instance records (color + shadow + light passes) but the GPU \
         binds at most {max_binding_bytes} bytes of instance storage ({max_records} records of {INSTANCE_RECORD_BYTES} \
         bytes). Reduce the visible objects or the shadow casters (fewer shadow cascades or light shadows, a shorter \
         shadow distance), then draw again."
    ))
}

impl Candidate {
    /// The draw this object belongs to (after a shader the GPU rejected has fallen back to the default one).
    pub(crate) fn key(&self) -> BatchKey {
        BatchKey {
            shader: self.shader,
            variant: self.variant,
            mesh: self.mesh,
            skin: self.skin,
            texture: self.texture,
            normal_map: self.normal_map,
            orm_map: self.orm_map,
            emissive_map: self.emissive_map,
            sheen_maps: self.sheen_maps,
        }
    }
}

impl Batch3 {
    /// A batch of one object that starts at instance `first` of the instance buffer.
    pub(crate) fn start(key: BatchKey, first: u32) -> Self {
        Self {
            shader: key.shader,
            variant: key.variant,
            mesh: key.mesh,
            skin: key.skin,
            texture: key.texture,
            normal_map: key.normal_map,
            orm_map: key.orm_map,
            emissive_map: key.emissive_map,
            sheen_maps: key.sheen_maps,
            first,
            count: 1,
            arg: 0,
            meshlet: None,
        }
    }

    /// The identity of this batch's draw.
    pub(crate) fn key(&self) -> BatchKey {
        BatchKey {
            shader: self.shader,
            variant: self.variant,
            mesh: self.mesh,
            skin: self.skin,
            texture: self.texture,
            normal_map: self.normal_map,
            orm_map: self.orm_map,
            emissive_map: self.emissive_map,
            sheen_maps: self.sheen_maps,
        }
    }

    /// Whether one more instance of `key` fits this batch: same draw identity, below one draw's instance limit.
    pub(crate) fn can_extend(&self, key: BatchKey, capacity: u32) -> bool {
        self.count < capacity && self.key() == key
    }

    /// Key of the bind group for this batch's maps; `None` = the plain texture group is enough.
    pub(crate) fn maps(&self, nearest: bool) -> Option<crate::renderer::MaterialMapsKey> {
        let any = self.normal_map.is_some() || self.orm_map.is_some() || self.emissive_map.is_some();
        any.then_some((self.texture, self.normal_map, self.orm_map, self.emissive_map, nearest))
    }
}

/// Intermediate image of the post chain.
pub(crate) struct PostTarget {
    pub(crate) size: (u32, u32),
    pub(crate) _texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
}

/// Color after the temporal resolve (before the 2D layer), plus the depth at the original 3D resolution.
pub(crate) struct TaaImage {
    pub(crate) color: wgpu::Texture,
    pub(crate) color_view: wgpu::TextureView,
    pub(crate) depth: wgpu::Texture,
    pub(crate) depth_view: wgpu::TextureView,
    /// R8 coverage written by the temporal resolve only while the scene contains blended effects.
    pub(crate) reactive: Option<wgpu::TextureView>,
}

/// Read and write sides stay distinct until a new frame: F12 encodes two resolves before one submission.
pub(crate) struct TaaHistory {
    pub(crate) size: (u32, u32),
    pub(crate) scene_size: (u32, u32),
    pub(crate) previous: TaaImage,
    pub(crate) current: TaaImage,
    pub(crate) motion: crate::motion::Motion,
    pub(crate) resources: wgpu::BindGroup,
    /// The frame written to `current`. The two draws of one frame must also agree on whether to blend.
    pub(crate) frame: Option<u64>,
    pub(crate) usable: bool,
}

pub(crate) struct Capture {
    pub(crate) size: (u32, u32),
    pub(crate) texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
}

pub(crate) struct SurfaceState {
    pub(crate) surface: wgpu::Surface<'static>,
    pub(crate) config: wgpu::SurfaceConfiguration,
    pub(crate) view_format: wgpu::TextureFormat,
}

pub(crate) type SurfaceFactory = Box<dyn Fn(&wgpu::Instance) -> Option<wgpu::Surface<'static>>>;

/// 1x1 default maps bound when a material has no normal / ORM map.
pub(crate) struct FlatMaps {
    pub(crate) normal: wgpu::TextureView,
    pub(crate) orm: wgpu::TextureView,
    pub(crate) white: wgpu::TextureView,
}

/// What a texture means to a material: decides its format and how its mips are made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MapRole {
    /// Tangent-space normals: mips are averaged as vectors and normalized.
    Normal,
    /// Independent numbers per channel.
    Data,
    /// Independent sRGB color: e.g. fabric roughness in alpha is *not* transparency.
    SheenColor,
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use super::*;
    use crate::uniforms::ObjectUniform;

    /// An opaque, untextured object of `mesh` whose base map is `texture`.
    fn key(mesh: usize, texture: Option<usize>) -> BatchKey {
        BatchKey {
            shader: ShaderRef::Default,
            variant: 0,
            mesh,
            skin: None,
            texture,
            normal_map: None,
            orm_map: None,
            emissive_map: None,
            sheen_maps: [None; 2],
        }
    }

    /// Builds the instance plan of a frame the way the scene pass does: records in draw order, one batch at a time.
    fn plan(keys: &[BatchKey], capacity: u32) -> Vec<Batch3> {
        let mut batches = Vec::new();
        for (first, &key) in keys.iter().enumerate() {
            let first = first as u32;
            push_instance(&mut batches, key, first, capacity, false);
        }
        batches
    }

    /// 5000 copies of one mesh are one draw with 5000 instances, not 79 windows of 64.
    #[test]
    fn one_mesh_many_objects_batches_once() {
        let keys = vec![key(3, None); 5000];
        let batches = plan(&keys, instance_capacity(2 << 30));
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].count, 5000);
        assert_eq!(batches[0].first, 0);
        assert_eq!(batches[0].mesh, 3);
    }

    /// Two materials of the same mesh are two draws, each with its own instance range.
    #[test]
    fn different_materials_split_batches() {
        let (a, b) = (key(3, Some(0)), key(3, Some(1)));
        let batches = plan(&[a, a, b, b], 1024);
        assert_eq!(batches.len(), 2);
        assert_eq!((batches[0].count, batches[1].count), (2, 2));
        assert_eq!((batches[0].first, batches[1].first), (0, 2));
    }

    /// A frame that outgrows the instance buffer doubles it (a power of two), it does not reallocate every frame.
    #[test]
    fn instance_buffer_grows_geometrically() {
        assert_eq!(grown_capacity(64 * 1024, 64 * 1024, usize::MAX), None);
        assert_eq!(grown_capacity(64 * 1024, 64 * 1024 + 1, usize::MAX), Some(128 * 1024));
        assert_eq!(grown_capacity(64 * 1024, 200 * 1024, usize::MAX), Some(256 * 1024));
    }

    /// Growth rounds up to a power of two, is clamped to the binding limit, and never leaves the frame short when the
    /// request itself fits: the instance buffer can never grow past what one storage binding holds.
    #[test]
    fn instance_buffer_growth_is_clamped_to_the_storage_binding_limit() {
        let max = 4 << 20;
        assert_eq!(grown_capacity(0, 1, max), Some(1));
        assert_eq!(grown_capacity(1, 2, max), Some(2));
        assert_eq!(grown_capacity(3, 4, max), Some(4));
        assert_eq!(grown_capacity(4 << 20, 4 << 20, max), None);
        // The next power of two is past the limit: clamp to the limit, not to the power of two.
        assert_eq!(grown_capacity(1 << 20, (1 << 20) + 1, 1_500_000), Some(1_500_000));
        assert_eq!(grown_capacity(1 << 20, 3 << 20, max), Some(max));
        for needed in [1usize, 208, 1000, 1 << 20, 3 << 20, 7 << 20] {
            let got = grown_capacity(0, needed, max).expect("the buffer must grow");
            assert!(got <= max, "{got} bytes is above the {max}-byte clamp for a {needed}-byte frame");
            if needed <= max {
                assert!(got >= needed, "{got} bytes leaves the {needed}-byte frame short");
            }
        }
    }

    #[test]
    fn shadow_references_do_not_consume_another_object_binding() {
        let binding = 3 * INSTANCE_RECORD_BYTES;
        let passes = 1 + MAX_CASCADES + MAX_SHADOWED;
        assert!(check_scene_budget(3, 3 * passes, binding, true).is_ok());
        assert!(check_scene_budget(4, 4, binding, false).is_err());
        assert!(check_scene_budget(3, (binding / INDIRECT_ARGS_BYTES + 1) as usize, binding, true).is_err());
        assert!(check_scene_budget(3, (binding / 4 + 1) as usize, binding, false).is_err());
    }

    /// The record boundary is exact: a binding of exactly three records draws three and refuses the fourth, with the
    /// coded budget error naming the binding, the records, the maximum and the fix.
    #[test]
    fn instance_budget_boundary_is_the_last_record_that_fits() {
        assert_eq!(size_of::<ObjectUniform>(), 304);
        let binding = 3 * 304u64;
        assert_eq!(instance_capacity(binding), 3);
        assert_eq!(instance_buffer_limit(binding), 3 * 304);
        assert!(instances_fit(3, binding));
        assert!(!instances_fit(4, binding));
        assert!(check_instance_budget(3, binding).is_ok());
        let err = check_instance_budget(4, binding).expect_err("one record past the binding must be refused");
        assert!(err.starts_with(INSTANCE_BUDGET_CODE), "the error carries the stable code: {err}");
        assert!(err.starts_with("SPK-1502"), "{err}");
        assert!(err.contains(&binding.to_string()), "the binding bytes are named: {err}");
        assert!(err.contains("4 instance records"), "the drawn record count is named: {err}");
        assert!(err.contains("3 records"), "the maximum record count is named: {err}");
        assert!(err.to_lowercase().contains("shadow caster"), "the fix is named: {err}");
    }

    /// The byte cap the instance buffer grows to is the binding limit rounded down to whole records: it never exceeds
    /// the binding, and one record past the cap does not fit.
    #[test]
    fn instance_buffer_limit_never_exceeds_the_storage_binding() {
        let record = size_of::<ObjectUniform>() as u64;
        for binding in [record, 3 * record, 64 * 1024, 128 << 20, 2 << 30] {
            let limit = instance_buffer_limit(binding);
            assert!(limit as u64 <= binding, "{limit} bytes above a {binding}-byte binding");
            assert_eq!(limit, instance_capacity(binding) as usize * record as usize);
            let records = instance_capacity(binding);
            assert!(instances_fit(records, binding), "{records} records above a {binding}-byte binding");
            assert!(!instances_fit(records + 1, binding), "{records} + 1 records still fit a {binding}-byte binding");
        }
        // A pathological limit still holds one record, so a draw can always proceed one instance at a time.
        assert_eq!(instance_capacity(0), 1);
        assert_eq!(instance_buffer_limit(0), record as usize);
        assert!(!instances_fit(1, 0));
    }

    /// A run longer than one draw can cover is split at the limit: every object is drawn exactly once, back to back.
    #[test]
    fn batch_splits_at_binding_limit_without_dropping_objects() {
        // The storage binding limit turns into a record count, and never into a zero-capacity draw.
        assert_eq!(instance_capacity(0), 1);
        assert_eq!(instance_capacity(128 << 20) as usize, (128usize << 20) / size_of::<ObjectUniform>());
        let keys = vec![key(7, None); 1000];
        let batches = plan(&keys, 7);
        assert_eq!(batches.len(), 1000usize.div_ceil(7));
        let mut next = 0;
        for b in &batches {
            assert!((1..=7).contains(&b.count), "{} instances in one draw", b.count);
            assert_eq!(b.first, next, "the batches must cover the records without a gap");
            next += b.count;
        }
        assert_eq!(next, 1000);
    }
}

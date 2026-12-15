// Sun shadow map and light shadow cubes: depth only, with an optional coverage test. Reads the same per-object instance records as the scene pass,
// so `Object` must match ObjectUniform field for field (a shorter struct shifts every instance after the first).
struct Object {
    model: mat4x4<f32>,
    normal_matrix: mat4x4<f32>,
    color: vec4<f32>,
    data: vec4<f32>,
    info: vec4<f32>,
    pbr: vec4<f32>,
    emissive: vec4<f32>,
    coat: vec4<f32>,
    glass: vec4<f32>,
    glass_tint: vec4<f32>,
    subsurface: vec4<f32>,
    subsurface_tint: vec4<f32>,
    terrain: vec4<f32>,
};

@group(0) @binding(0) var<uniform> light_view_proj: mat4x4<f32>;
@group(1) @binding(0) var<storage, read> objects: array<Object>;
@group(1) @binding(1) var<storage, read> visible: array<u32>;

@vertex
fn vs_main(@location(0) position: vec3<f32>, @builtin(instance_index) i: u32) -> @builtin(position) vec4<f32> {
    return light_view_proj * objects[visible[i]].model * vec4<f32>(position, 1.0);
}

// Use the very same sampling and coverage as the standard surface. A zero cutoff, a terrain chunk
// or a constant fully opaque material stays on vs_main, with no fragment or texture binding.
@group(2) @binding(0) var base_texture: texture_2d<f32>;
@group(2) @binding(1) var base_sampler: sampler;

struct ShadowVertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) @interpolate(flat) cutoff: f32,
};

@vertex
fn vs_mask(
    @location(0) position: vec3<f32>, @location(2) uv: vec2<f32>, @location(4) tint: vec4<f32>,
    @builtin(instance_index) i: u32,
) -> ShadowVertex {
    let o = objects[visible[i]];
    var v: ShadowVertex;
    v.clip = light_view_proj * o.model * vec4<f32>(position, 1.0);
    v.uv = uv * o.info.xy;
    v.alpha = o.color.a * tint.a;
    v.cutoff = o.emissive.a;
    return v;
}

@fragment
fn fs_mask(v: ShadowVertex) {
    if (v.alpha * textureSample(base_texture, base_sampler, v.uv).a < v.cutoff) {
        discard;
    }
}

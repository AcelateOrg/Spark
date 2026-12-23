// Sun shadow map and lamp shadow tiles: depth only, with an optional coverage test. The object record comes from
// object.wgsl in spark-core, which is put in front of this file.
@group(0) @binding(0) var<uniform> light_view_proj: mat4x4<f32>;

// The place of a caster's vertex in the world. Its level of detail was chosen for the whole cell of copies.
fn placed(position: vec3<f32>, uv: vec2<f32>, i: u32, vertex: u32) -> SparkImpostor {
    let word = spark_load_object(i, vec3<f32>(0.0), false);
    var at = SparkImpostor(spark_bend(position, vec3<f32>(0.0), vec3<f32>(0.0), vertex).position, vec3<f32>(0.0), vec3<f32>(0.0), uv);
    if (object.extra.w > 0.0) {
        // The third row of an orthographic view-projection points along the light.
        let along = vec3<f32>(light_view_proj[0].z, light_view_proj[1].z, light_view_proj[2].z);
        at = spark_impostor(position, uv, object.model[3].xyz - along * 1e6);
    }
    at.position = spark_sway((object.model * vec4<f32>(at.position, 1.0)).xyz);
    return at;
}

@vertex
fn vs_main(@location(0) position: vec3<f32>, @builtin(vertex_index) vertex: u32, @builtin(instance_index) i: u32) -> @builtin(position) vec4<f32> {
    return light_view_proj * vec4<f32>(placed(position, vec2<f32>(0.0), i, vertex).position, 1.0);
}

// One triangle over the viewport at the far plane.
@vertex
fn vs_clear(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 1.0, 1.0);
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
    @builtin(vertex_index) vertex: u32, @builtin(instance_index) i: u32,
) -> ShadowVertex {
    let at = placed(position, uv, i, vertex);
    return shadow_vertex(at.position, at.uv, tint.a);
}

fn shadow_vertex(world: vec3<f32>, uv: vec2<f32>, tint: f32) -> ShadowVertex {
    let o = object;
    var v: ShadowVertex;
    v.clip = light_view_proj * vec4<f32>(world, 1.0);
    let u = floor(o.subsurface_tint.a / 4096.0);
    v.uv = uv * o.info.xy + vec2<f32>(u, o.subsurface_tint.a - u * 4096.0) / 4096.0;
    v.alpha = o.color.a * tint;
    v.cutoff = o.emissive.a;
    return v;
}

@fragment
fn fs_mask(v: ShadowVertex) {
    if (v.alpha * textureSample(base_texture, base_sampler, v.uv).a < v.cutoff) {
        discard;
    }
}

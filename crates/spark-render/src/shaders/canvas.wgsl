// Spark 2D canvas: textured, vertex-colored triangles in virtual pixels (origin top-left, Y down), lit per pixel by
// up to 64 2D lights. Shadow lights read a polar shadow map built by `cs_shadow` from this frame's occluder segments.

const TAU: f32 = 6.283185307179586;
const ANGULAR: u32 = 512u;
// Mirrors spark_core::canvas::MAX_LIGHTS_2D and MAX_OCCLUDERS_2D (the uniform / storage buffer sizes).
const MAX_LIGHTS: u32 = 64u;
const MAX_OCCLUDERS: u32 = 4096u;
// `pow(0, 0)` is undefined: a zero falloff exponent becomes a hard edge instead.
const MIN_FALLOFF: f32 = 0.1;
// A pixel within this distance of the segment hit counts as lit: hides the half-texel step of the polar map.
const SHADOW_BIAS: f32 = 0.5;
// Fixed taps across the soft edge: the same scene gives the same pixels in every run.
const TAPS: u32 = 5u;
// Directions closer to parallel than this never cross (avoids dividing by ~0).
const PARALLEL_EPSILON: f32 = 1e-6;
// Guard for the angular width of the soft edge: at the light's own center it would divide by zero.
const MIN_DISTANCE: f32 = 1.0;

struct Light {
    pos_radius: vec4<f32>,   // center x, y, reach, falloff
    color: vec4<f32>,        // linear RGB
    energy_soft: vec2<f32>,  // strength, soft shadow width in virtual pixels
    at: u32,                 // first global vertex index the light reaches
    layer: u32,              // 0 scene, 1 ui
    flags: u32,              // bit 0: casts shadows
    pad0: u32,
    pad1: u32,
    pad2: u32,
};

struct Canvas {
    scale_offset: vec4<f32>,  // virtual px -> clip space: pos * xy + zw
    ambient: vec4<f32>,       // linear RGB every draw starts from
    counts: vec4<u32>,        // lights, occluders, scene vertices, shadow lights
    lights: array<Light, 64>,
};

@group(0) @binding(0) var<uniform> canvas: Canvas;
@group(0) @binding(1) var shadow_map: texture_2d<f32>;

// Compute-only resources (never used by the vertex / fragment entry points).
@group(0) @binding(1) var<storage, read> occluders: array<vec4<f32>>;
@group(0) @binding(2) var shadows: texture_storage_2d<r32float, write>;

@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var tex_sampler: sampler;

struct VsIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) pixel: vec2<f32>,
    @location(3) @interpolate(flat) index: u32,
};

@vertex
fn vs_main(v: VsIn, @builtin(vertex_index) index: u32) -> VsOut {
    var out: VsOut;
    out.clip = vec4<f32>(v.pos * canvas.scale_offset.xy + canvas.scale_offset.zw, 0.0, 1.0);
    out.uv = v.uv;
    out.color = v.color;
    out.pixel = v.pos;
    // The draw range's `firstVertex` is included, so this is the vertex index in the whole canvas buffer.
    out.index = index;
    return out;
}

/// One texel of a light's row: the distance to the nearest occluder along that angle, or the light's radius.
fn shadow_distance(light_index: u32, texel: i32) -> f32 {
    let wrapped = ((texel % i32(ANGULAR)) + i32(ANGULAR)) % i32(ANGULAR);
    return textureLoad(shadow_map, vec2<i32>(wrapped, i32(light_index)), 0).r;
}

/// How much of a shadow light reaches a pixel: 1 clear, 0 behind an occluder. A soft light averages a fixed 5-tap
/// pattern across its edge, so the same scene gives the same pixels in every run.
fn shadow_visibility(light_index: u32, delta: vec2<f32>, distance: f32, soft: f32) -> f32 {
    // The map's texel 0 is angle 0 (+x); `fract` wraps atan2's -pi..pi onto the same circle.
    let center = fract(atan2(delta.y, delta.x) / TAU + 1.0);  // 0..1 around the light
    let base = center * f32(ANGULAR);
    if (soft <= 0.0) {
        return select(0.0, 1.0, distance <= shadow_distance(light_index, i32(round(base))) + SHADOW_BIAS);
    }
    // Half of the soft edge in angular texels at this distance: the edge is `soft` virtual pixels wide.
    let half = soft * 0.5 / max(distance, MIN_DISTANCE) * f32(ANGULAR) / TAU;
    var clear = 0.0;
    for (var i = 0u; i < TAPS; i += 1u) {
        let k = f32(i) / f32(TAPS - 1u) * 2.0 - 1.0;  // -1 .. 1
        let stored = shadow_distance(light_index, i32(round(base + k * half)));
        clear += select(0.0, 1.0, distance <= stored + SHADOW_BIAS);
    }
    return clear / f32(TAPS);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    var color = textureSample(tex, tex_sampler, in.uv) * in.color;
    let layer = select(1u, 0u, in.index < canvas.counts.z);
    var light_sum = canvas.ambient.rgb;
    let count = min(canvas.counts.x, MAX_LIGHTS);
    for (var i = 0u; i < count; i += 1u) {
        let l = canvas.lights[i];
        if (l.at > in.index || l.layer != layer) {
            continue;
        }
        if (l.energy_soft.x <= 0.0 || l.pos_radius.z <= 0.0) {
            continue;
        }
        let delta = in.pixel - l.pos_radius.xy;
        let distance = length(delta);
        if (distance >= l.pos_radius.z) {
            continue;
        }
        let falloff = pow(max(1.0 - distance / l.pos_radius.z, 0.0), max(l.pos_radius.w, MIN_FALLOFF));
        var k = l.energy_soft.x * falloff;
        if ((l.flags & 1u) != 0u && canvas.counts.y > 0u) {
            k *= shadow_visibility(i, delta, distance, l.energy_soft.y);
        }
        if (k <= 0.0) {
            continue;
        }
        light_sum += l.color.rgb * k;
    }
    // Alpha comes from the texture and the unlit vertex color, never from the lights.
    return vec4<f32>(color.rgb * clamp(light_sum, vec3<f32>(0.0), vec3<f32>(1.0)), color.a);
}

/// Fills the polar shadow map: one invocation per angular texel, one row per 2D light. Non-shadow lights leave their
/// row unwritten; the fragment shader only samples a row it knows is a shadow light.
@compute @workgroup_size(64, 1, 1)
fn cs_shadow(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= ANGULAR || id.y >= canvas.counts.x) {
        return;
    }
    let l = canvas.lights[id.y];
    if ((l.flags & 1u) == 0u || l.energy_soft.x <= 0.0 || l.pos_radius.z <= 0.0) {
        return;
    }
    let origin = l.pos_radius.xy;
    let radius = l.pos_radius.z;
    let angle = (f32(id.x) + 0.5) * TAU / f32(ANGULAR);
    let dir = vec2<f32>(cos(angle), sin(angle));
    var nearest = radius;
    let count = min(canvas.counts.y, MAX_OCCLUDERS);
    for (var i = 0u; i < count; i += 1u) {
        let s = occluders[i];
        let a = s.xy;
        let ab = s.zw - a;
        let denom = dir.x * ab.y - dir.y * ab.x;
        if (abs(denom) < PARALLEL_EPSILON) {
            continue;
        }
        let q = a - origin;
        let t = (q.x * ab.y - q.y * ab.x) / denom;  // along the ray
        let u = (q.x * dir.y - q.y * dir.x) / denom;  // along the segment
        if (t >= 0.0 && t < nearest && u >= 0.0 && u <= 1.0) {
            nearest = t;
        }
    }
    textureStore(shadows, vec2<i32>(i32(id.x), i32(id.y)), vec4<f32>(nearest, 0.0, 0.0, 0.0));
}

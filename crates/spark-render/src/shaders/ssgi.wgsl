// Screen-space global illumination (see ssgi.rs): gathered at half resolution from the frame just drawn (the SSR
// history), then blurred along X and Y with weights that stop at depth edges. The surface shader of the next frame reads
// the result where its pixel was in this frame (frame.prev_view_proj), so the light follows moving cameras exactly.

struct Params {
    view_proj: mat4x4<f32>,     // of the frame in the history
    inv_view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,      // xyz
    // x = ray length (m), y = frame number (rotates the rays), z = near, w = far
    gi: vec4<f32>,
    // xy = blur direction in texels of the GI target (0 for the gather), zw = 1 / GI target size
    blur: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var history_color: texture_2d<f32>;
@group(0) @binding(2) var history_depth: texture_depth_2d;
@group(0) @binding(3) var linear_clamp: sampler;
// The gathered (or half-blurred) GI that a blur pass reads.
@group(0) @binding(4) var gi_input: texture_2d<f32>;

// Bounce rays per gathered pixel, rotated every frame.
const RAYS: u32 = 8u;
// Steps per ray: diffuse light needs nearby surfaces, not exact hits.
const STEPS: u32 = 12u;
// Blur taps on each side of the center.
const BLUR_RADIUS: i32 = 4;
// A hit must rise at least this far above the surface plane per metre of distance (sin of about 6 degrees) to be
// another surface rather than the starting one.
const SELF_HIT_HEIGHT: f32 = 0.1;
// Normal reconstruction looks this many full-resolution pixels to each side: one pixel apart, far floors differ in
// depth by less than its precision.
const NORMAL_TAPS: f32 = 2.0;
// How much a neighbour may differ in view depth (share of the center's depth) and still count as the same surface.
const DEPTH_TOLERANCE: f32 = 0.04;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: VsOut;
    out.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(p.x, 1.0 - p.y);
    return out;
}

fn linear_depth(raw: f32) -> f32 {
    let near = params.gi.z;
    let far = params.gi.w;
    return far * near / (near + raw * (far - near));
}

fn depth_at(uv: vec2<f32>) -> f32 {
    let size = vec2<f32>(textureDimensions(history_depth));
    let px = clamp(vec2<i32>(uv * size), vec2<i32>(0), vec2<i32>(size) - vec2<i32>(1));
    return textureLoad(history_depth, px, 0);
}

fn world_at(uv: vec2<f32>, raw: f32) -> vec3<f32> {
    let ndc = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, raw, 1.0);
    let w = params.inv_view_proj * ndc;
    return w.xyz / w.w;
}

// PCG integer hash (Jarzynski & Olano 2020): uniform at any pixel coordinate. The classic fract(sin(x) * 43758) hash
// loses f32 precision for coordinates in the hundreds, and its patterns showed as horizontal bands at 1080p.
fn pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// A 0..1 value per pixel and frame (`salt` gives independent values for the same pixel).
fn hash(p: vec2<f32>, salt: u32) -> f32 {
    let q = vec2<u32>(p);
    let h = pcg(q.x + pcg(q.y + pcg(u32(params.gi.y) + salt * 1013u)));
    return f32(h) / 4294967295.0;
}

// The first surface along `dir` from `p` that lies above the surface the ray left (`origin`, normal `n`): rgb = its
// light, a = 1 on a hit. A "hit" below that plane is the surface itself seen through depth rounding: it would bounce the
// floor's own light back onto it in bands, so it does not count.
fn march(p: vec3<f32>, dir: vec3<f32>, jitter: f32, origin: vec3<f32>, n: vec3<f32>) -> vec4<f32> {
    let step = params.gi.x / f32(STEPS);
    var t = step * (0.2 + jitter);
    for (var i = 0u; i < STEPS; i = i + 1u) {
        let clip = params.view_proj * vec4<f32>(p + dir * t, 1.0);
        if (clip.w <= 1e-4) {
            break;
        }
        let ndc = clip.xyz / clip.w;
        let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        if (any(uv <= vec2<f32>(0.0)) || any(uv >= vec2<f32>(1.0))) {
            break;
        }
        let scene_raw = depth_at(uv);
        if (scene_raw > 0.0 && ndc.z < scene_raw) {
            if (linear_depth(ndc.z) - linear_depth(scene_raw) < step * 2.0 + 0.05) {
                let hit = world_at(uv, scene_raw);
                if (dot(hit - origin, n) < SELF_HIT_HEIGHT * length(hit - origin)) {
                    break;
                }
                return vec4<f32>(textureSampleLevel(history_color, linear_clamp, uv, 0.0).rgb, 1.0);
            }
            break;
        }
        t = t + step;
    }
    return vec4<f32>(0.0);
}

// rgb = average light of the surfaces the bounce rays hit, a = share of rays that hit (0 for the sky).
@fragment
fn fs_gather(in: VsOut) -> @location(0) vec4<f32> {
    let raw = depth_at(in.uv);
    if (raw <= 0.0) {
        return vec4<f32>(0.0);
    }
    let p0 = world_at(in.uv, raw);
    // The normal from neighbouring depth samples: on each axis the side whose point is nearer to this one, so an edge
    // between two surfaces does not bend the normal of either.
    let texel = NORMAL_TAPS / vec2<f32>(textureDimensions(history_depth));
    let ox = vec2<f32>(texel.x, 0.0);
    let oy = vec2<f32>(0.0, texel.y);
    let xr = world_at(in.uv + ox, depth_at(in.uv + ox)) - p0;
    let xl = p0 - world_at(in.uv - ox, depth_at(in.uv - ox));
    let yd = world_at(in.uv + oy, depth_at(in.uv + oy)) - p0;
    let yu = p0 - world_at(in.uv - oy, depth_at(in.uv - oy));
    let dx = select(xl, xr, dot(xr, xr) < dot(xl, xl));
    let dy = select(yu, yd, dot(yd, yd) < dot(yu, yu));
    var n = normalize(cross(dy, dx));
    let to_camera = params.camera_pos.xyz - p0;
    if (dot(n, to_camera) < 0.0) {
        n = -n;
    }
    if (any(n != n)) {
        return vec4<f32>(0.0);
    }
    let p = p0 + n * (0.02 + 0.002 * length(to_camera));
    let jitter = hash(in.pos.xy, 0u);
    let spin = hash(in.pos.xy, 1u) * 6.2831853;
    let t = normalize(select(cross(n, vec3<f32>(0.0, 1.0, 0.0)), cross(n, vec3<f32>(1.0, 0.0, 0.0)), abs(n.y) > 0.9));
    let b = cross(n, t);
    var sum = vec3<f32>(0.0);
    var hits = 0.0;
    for (var k = 0u; k < RAYS; k = k + 1u) {
        let u = (f32(k) + jitter) / f32(RAYS);
        let phi = spin + f32(k) * 2.3999632;
        let r = sqrt(u);
        let dir = normalize(t * (r * cos(phi)) + b * (r * sin(phi)) + n * sqrt(max(1.0 - u, 0.0)));
        let hit = march(p, dir, jitter, p0, n);
        sum = sum + hit.rgb * hit.a;
        hits = hits + hit.a;
    }
    if (hits <= 0.0) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(sum / hits, hits / f32(RAYS));
}

// One direction of the depth-aware blur.
@fragment
fn fs_blur(in: VsOut) -> @location(0) vec4<f32> {
    let center_raw = depth_at(in.uv);
    if (center_raw <= 0.0) {
        return vec4<f32>(0.0);
    }
    let center = linear_depth(center_raw);
    var sum = vec4<f32>(0.0);
    var weight = 0.0;
    for (var i = -BLUR_RADIUS; i <= BLUR_RADIUS; i = i + 1) {
        let uv = in.uv + params.blur.xy * params.blur.zw * f32(i);
        let raw = depth_at(uv);
        if (raw <= 0.0) {
            continue;
        }
        let diff = abs(linear_depth(raw) - center) / max(center, 1e-3);
        let spatial = exp(-f32(i * i) / (2.0 * f32(BLUR_RADIUS * BLUR_RADIUS) * 0.5));
        let w = spatial * max(1.0 - diff / DEPTH_TOLERANCE, 0.0);
        sum = sum + textureSampleLevel(gi_input, linear_clamp, uv, 0.0) * w;
        weight = weight + w;
    }
    if (weight <= 1e-5) {
        return textureSampleLevel(gi_input, linear_clamp, in.uv, 0.0);
    }
    return sum / weight;
}

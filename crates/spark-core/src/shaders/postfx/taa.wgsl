// Temporal antialiasing with a velocity buffer, and temporal upscaling.
//
// `velocity_fs` reconstructs camera motion from raw reversed-Z depth. `motion_vs` / `motion_fs` then
// replace it on moving opaque objects, using both the old transform and the old deformed positions.
// The scene-resolution result in `texture2` carries motion, predicted previous depth and validity.
//
// `post` mixes the new image with the history image (`texture1`) found through that motion. The
// history is clamped to the 3x3 neighbourhood of the new image (intersected with a variance box),
// so a moving edge does not smear. A disoccluded pixel starts over even if its old uv is on screen:
// the resolve sees the previous scene depth in the binding the velocity pass uses for current depth.
//
// When the pass renders at a higher resolution than its input (`graphics.render_scale` below 1), the
// low-resolution scene is reconstructed with a Catmull-Rom kernel instead of a bilinear tap, and the
// history is read with the same kernel. `sharpen_fs` then puts back the edge contrast the
// reconstruction flattens. The scene resolution is the input size, so the same module serves both
// paths; the final copy to the screen follows.
//
// The sub-pixel jitter the scene pass applies is part of both matrices used by `velocity_fs`, so it
// cancels: a still camera produces zero motion and the image converges instead of drifting.

struct Params {
    blend: f32,  // share of the new frame (1 = no history)
}

// Alpha and additive draws do not write depth or velocity. During their resolve the opaque scene
// is available at scene resolution, the previous mask at history resolution (also for upscaling).
@group(0) @binding(5) var taa_opaque: texture_2d<f32>;
@group(0) @binding(6) var taa_previous_mask: texture_2d<f32>;

// Half-width of the variance box, in standard deviations of the 3x3 neighbourhood.
const TAA_GAMMA: f32 = 1.25;
// Unsharp-mask strength of the upscale: low enough to keep noise under control, high enough to give
// back the edge a 0.67x reconstruction softens. The 2D scene layer is drawn after it and stays crisp.
const TAA_SHARPEN: f32 = 0.35;

fn taa_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Bright pixels count less, so that single ones do not flicker.
fn taa_weigh(c: vec3<f32>) -> vec3<f32> {
    return c / (1.0 + taa_luma(c));
}

fn taa_unweigh(c: vec3<f32>) -> vec3<f32> {
    return c / max(1.0 - taa_luma(c), 0.0001);
}

fn cubic_weight(t: f32) -> vec4<f32> {
    let t2 = t * t;
    let t3 = t2 * t;
    return vec4<f32>(
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2,
    );
}

// Catmull-Rom reconstruction of `tex` at `uv`: 4x4 texel taps weighted by the cubic kernel, then
// clamped to the local 2x2 box so the negative lobes cannot ring on a hard edge.
fn catmull_rom(tex: texture_2d<f32>, size: vec2<f32>, uv: vec2<f32>) -> vec4<f32> {
    let p = uv * size - vec2<f32>(0.5);
    let base = vec2<i32>(floor(p));
    let f = p - floor(p);
    let wx = cubic_weight(f.x);
    let wy = cubic_weight(f.y);
    let max_i = vec2<i32>(max(size, vec2<f32>(1.0))) - vec2<i32>(1);
    var sum = vec4<f32>(0.0);
    for (var j = 0; j < 4; j = j + 1) {
        for (var i = 0; i < 4; i = i + 1) {
            let at = clamp(base + vec2<i32>(i - 1, j - 1), vec2<i32>(0), max_i);
            sum = sum + textureLoad(tex, at, 0) * wx[i] * wy[j];
        }
    }
    let c0 = textureLoad(tex, clamp(base, vec2<i32>(0), max_i), 0);
    let c1 = textureLoad(tex, clamp(base + vec2<i32>(1, 0), vec2<i32>(0), max_i), 0);
    let c2 = textureLoad(tex, clamp(base + vec2<i32>(0, 1), vec2<i32>(0), max_i), 0);
    let c3 = textureLoad(tex, clamp(base + vec2<i32>(1, 1), vec2<i32>(0), max_i), 0);
    return clamp(sum, min(min(c0, c1), min(c2, c3)), max(max(c0, c1), max(c2, c3)));
}

// The portable shader profile does not require half packing instructions. Projected depth is already
// in [0,1], so only positive, finite binary16 values are needed. Subnormals are in units of 2^-24;
// for normal values rebias the exponent (127 to 15) and round the significand to nearest, ties to even.
fn encode_depth16(depth: f32) -> u32 {
    if (depth < 0.00006103515625) {
        return u32(round(depth * 16777216.0));
    }
    let bits = bitcast<u32>(depth);
    return (bits - 0x38000000u + 4095u + ((bits >> 13u) & 1u)) >> 13u;
}

fn decode_depth16(bits: u32) -> f32 {
    if (bits < 1024u) {
        return f32(bits) / 16777216.0;
    }
    return bitcast<f32>((bits << 13u) + 0x38000000u);
}

// Native: signed half-float uv vectors preserve subpixel motion without a bias around 0.5. On non-HDR
// adapters the renderer allocates linear UNORM8 data, never sRGB. Compand motion around the exact zero
// code 128; BA stores a half-float depth, with the reserved code 65535 meaning "no previous surface".
fn encode_motion(delta: vec2<f32>, depth: f32, valid: bool) -> vec4<f32> {
    if (pass_info.input_size.z < 0.5) {
        return vec4<f32>(delta, depth, select(0.0, 1.0, valid));
    }
    let rg = round(sign(delta) * sqrt(min(abs(delta), vec2<f32>(1.0))) * 127.0) + 128.0;
    let bits = select(65535u, encode_depth16(depth), valid);
    return vec4<f32>(rg, f32(bits & 255u), f32(bits >> 8u)) / 255.0;
}

fn decode_motion(value: vec4<f32>) -> vec4<f32> {
    if (pass_info.input_size.z < 0.5) {
        return value;
    }
    let bytes = round(value * 255.0);
    let rg = (bytes.rg - 128.0) / 127.0;
    let bits = u32(bytes.b) | (u32(bytes.a) << 8u);
    if (bits == 65535u) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(rg * abs(rg), decode_depth16(bits), 1.0);
}

fn projected_motion(uv: vec2<f32>, prev: vec4<f32>, sky: bool) -> vec4<f32> {
    if (prev.w <= 0.0 || (!sky && (prev.z < 0.0 || prev.z > prev.w))) {
        return encode_motion(vec2<f32>(0.0), 0.0, false);
    }
    let previous_uv = prev.xy / prev.w * vec2<f32>(0.5, -0.5) + 0.5;
    let delta = uv - previous_uv;
    return encode_motion(delta, select(prev.z / prev.w, 0.0, sky), all(abs(delta) <= vec2<f32>(1.0)));
}

@fragment
fn velocity_fs(p: PostInput) -> @location(0) vec4<f32> {
    let depth = raw_depth(p.uv);
    let ndc = vec4<f32>(p.uv.x * 2.0 - 1.0, 1.0 - p.uv.y * 2.0, depth, 1.0);
    let world = frame.inv_view_proj * ndc;
    if (depth == 0.0) {
        // A sky rotates with the camera but is unaffected by its translation.
        if (frame.proj[3][3] > 0.5) {
            return encode_motion(vec2<f32>(0.0), 0.0, true);
        }
        let direction = world.xyz - frame.camera_pos.xyz * world.w;
        return projected_motion(p.uv, frame.prev_view_proj * vec4<f32>(direction, 0.0), true);
    }
    return projected_motion(p.uv, frame.prev_view_proj * world, false);
}

struct MotionVertex {
    @location(0) position: vec3<f32>,
    @location(1) previous_position: vec3<f32>,
    @location(2) m0: vec4<f32>,
    @location(3) m1: vec4<f32>,
    @location(4) m2: vec4<f32>,
    @location(5) m3: vec4<f32>,
    @location(6) p0: vec4<f32>,
    @location(7) p1: vec4<f32>,
    @location(8) p2: vec4<f32>,
    @location(9) p3: vec4<f32>,
}

struct MotionPixel {
    @builtin(position) clip: vec4<f32>,
    @location(0) previous_clip: vec4<f32>,
}

@vertex
fn motion_vs(v: MotionVertex) -> MotionPixel {
    // Same order as default_vertex in surface.wgsl. Interpolate the old clip coordinates, not divided uv.
    let world = mat4x4<f32>(v.m0, v.m1, v.m2, v.m3) * vec4<f32>(v.position, 1.0);
    let old_world = mat4x4<f32>(v.p0, v.p1, v.p2, v.p3) * vec4<f32>(v.previous_position, 1.0);
    return MotionPixel(frame.view_proj * world, frame.prev_view_proj * old_world);
}

@fragment
fn motion_fs(p: MotionPixel) -> @location(0) vec4<f32> {
    let uv = p.clip.xy / input_size();
    let depth = raw_depth(uv);
    // The resolved MSAA depth is sample 0, not the pixel centre. Account for at most half a pixel of
    // depth slope then, while keeping the single-sample test tight. Hidden faces must not overwrite motion.
    let margin = 0.5 * pass_info.input_size.w * fwidth(p.clip.z) + 0.000002 * depth;
    if (depth == 0.0 || abs(depth - p.clip.z) > margin) {
        discard;
    }
    return projected_motion(uv, p.previous_clip, false);
}

// A stationary one-pixel feature can switch which pixel it covers when the jitter changes. A
// nearest depth test alone then restarts both pixels instead of accumulating their coverage.
// Only recover a reciprocal pair: the current surface must exist one sample towards the previous
// jitter, and the previous surface one sample the other way now. Both must be stationary. Require
// agreement to half-depth rounding precision here, not the general reprojection tolerance.
fn same_taa_sample(a: f32, b: f32) -> bool {
    return min(a, b) > 0.0 && abs(a - b) <= max(0.00000006, 0.0005 * max(a, b));
}

fn stationary_taa_sample(motion: vec4<f32>) -> bool {
    return motion.w > 0.5 && motion.z > 0.0 && all(abs(motion.xy) * input_size() < vec2<f32>(0.01));
}

fn taa_coverage_pair(uv: vec2<f32>, offset: vec2<f32>, predicted: f32, previous: f32) -> bool {
    if (!same_taa_sample(raw_depth(uv + offset), predicted)) {
        return false;
    }
    let other = decode_motion(textureSampleLevel(texture2, nearest_sampler, uv - offset, 0.0));
    return stationary_taa_sample(other) && same_taa_sample(other.z, previous);
}

fn taa_coverage_swap(uv: vec2<f32>, motion: vec4<f32>, shift: vec2<f32>, previous: f32) -> bool {
    let texel = 1.0 / input_size();
    if (!stationary_taa_sample(motion) || any(min(uv, vec2<f32>(1.0) - uv) <= texel)) {
        return false;
    }
    // The failed nearest tap must be the same surface the unshifted history pixel saw.
    if (!same_taa_sample(raw_depth(uv), previous)) {
        return false;
    }
    let step_uv = select(vec2<f32>(0.0), sign(shift) * texel, abs(shift) > 0.01 * texel);
    return taa_coverage_pair(uv, vec2<f32>(step_uv.x, 0.0), motion.z, previous)
        || taa_coverage_pair(uv, vec2<f32>(0.0, step_uv.y), motion.z, previous);
}

fn taa_depth_mismatch(depth: f32, predicted: f32) -> bool {
    let perspective = max(0.00000006, 0.02 * max(depth, predicted));
    let orthographic = max(0.0005, 0.02 * (1.0 - min(depth, predicted)));
    return abs(depth - predicted) > select(perspective, orthographic, frame.proj[3][3] > 0.5);
}

// The jitter-corrected nearest depth can be valid even when a moving silhouette is
// thinner than the bilinear footprint. Do not mix the backdrop into its new position.
fn taa_crosses_edge(uv: vec2<f32>, predicted: f32) -> bool {
    let fraction = fract(uv * input_size()) - 0.5;
    let across = abs(fraction) > vec2<f32>(0.01);
    if (!any(across)) {
        return false;
    }
    let adjacent = sign(fraction) / input_size();
    return taa_depth_mismatch(raw_depth(uv), predicted)
        || (across.x && taa_depth_mismatch(raw_depth(uv + vec2<f32>(adjacent.x, 0.0)), predicted))
        || (across.y && taa_depth_mismatch(raw_depth(uv + vec2<f32>(0.0, adjacent.y)), predicted))
        || (all(across) && taa_depth_mismatch(raw_depth(uv + adjacent), predicted));
}

fn taa_resolve(p: PostInput, current: vec4<f32>, current_mask: f32) -> vec4<f32> {
    let texel = 1.0 / input_size();
    // Temporal upscaling: the resolve target is bigger than its input.
    let upscale = output_size().x > input_size().x + 0.5;
    var input = current;
    if (upscale) {
        input = catmull_rom(input_texture, input_size(), p.uv);
    }
    let center = taa_weigh(input.rgb);
    if (params.blend > 0.999) {
        return input;
    }

    let motion = decode_motion(textureSampleLevel(texture2, nearest_sampler, p.uv, 0.0));
    let uv = p.uv - motion.xy;
    if (motion.w < 0.5 || any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) {
        return input;
    }
    // The accumulated color uses jitter-free motion. The previous depth is a single sample and still
    // has that frame's jitter. Compare in reversed-Z space, with relative tolerance and a half-float floor.
    let shift = frame.history_shift.xy * vec2<f32>(0.5, -0.5);
    let old_depth = raw_depth(uv + shift);
    let mismatch = taa_depth_mismatch(old_depth, motion.z);
    if ((old_depth == 0.0) != (motion.z == 0.0)) {
        return input;
    }
    // At native resolution with one sample per pixel the velocity and both depth grids correspond.
    if (mismatch && (upscale || pass_info.input_size.w > 0.5 || !taa_coverage_swap(p.uv, motion, shift, old_depth))) {
        return input;
    }
    if (!upscale && motion.z > 0.0 && !stationary_taa_sample(motion) && taa_crosses_edge(uv, motion.z)) {
        return input;
    }

    // 3x3 neighbourhood: bounded and variance-clipped, so a thin line cannot be pulled out of the
    // colours that surround it (the usual TAA "ghost" fix of Salvi / Karis).
    var lo = center;
    var hi = center;
    var sum = vec3<f32>(0.0);
    var sum2 = vec3<f32>(0.0);
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let uv = clamp(p.uv + vec2<f32>(f32(x), f32(y)) * texel, vec2<f32>(0.0), vec2<f32>(1.0));
            let c = taa_weigh(textureSampleLevel(input_texture, nearest_sampler, uv, 0.0).rgb);
            lo = min(lo, c);
            hi = max(hi, c);
            sum = sum + c;
            sum2 = sum2 + c * c;
        }
    }
    let mean = sum / 9.0;
    let sigma = sqrt(max(sum2 / 9.0 - mean * mean, vec3<f32>(0.0)));
    let low = max(lo, mean - sigma * TAA_GAMMA);
    let high = min(hi, mean + sigma * TAA_GAMMA);

    var old = textureSampleLevel(texture1, linear_sampler, uv, 0.0);
    if (upscale) {
        old = catmull_rom(texture1, vec2<f32>(textureDimensions(texture1)), uv);
    }
    // Keep variance rejection for lighting, but a moving translucent edge can leave a perfectly
    // plausible colour in the local box. Check both masks: after a particle moves or disappears
    // only the previous one covers its trail. Stable glass can still accumulate samples.
    let history = taa_weigh(old.rgb);
    let clipped = clamp(history, low, high);
    var coverage = current_mask;
    if (pass_info.output_size.z > 0.5) {
        coverage = max(coverage, textureSampleLevel(taa_previous_mask, linear_sampler, uv, 0.0).r);
    }
    let change = smoothstep(0.015, 0.14, length(history - center));
    let reactive = max(smoothstep(0.06, 0.35, length(history - clipped)), coverage * change);
    return vec4<f32>(taa_unweigh(mix(clipped, center, mix(params.blend, 1.0, reactive))), input.a);
}

fn post(p: PostInput) -> vec4<f32> {
    return taa_resolve(p, textureSampleLevel(input_texture, nearest_sampler, p.uv, 0.0), 0.0);
}

struct TaaResolved {
    @location(0) color: vec4<f32>,
    @location(1) mask: f32,
}

// Write coverage alongside the resolve, before the next stage or sharpening. Compare like-for-like
// taps at mip zero so the reconstruction kernel itself never generates a mask.
@fragment
fn reactive_fs(p: PostInput) -> TaaResolved {
    let opaque = textureSampleLevel(taa_opaque, nearest_sampler, p.uv, 0.0).rgb;
    let current = textureSampleLevel(input_texture, nearest_sampler, p.uv, 0.0);
    let mask = smoothstep(0.01, 0.12, length(taa_weigh(current.rgb) - taa_weigh(opaque)));
    return TaaResolved(taa_resolve(p, current, mask), mask);
}

// Unsharp mask after the temporal resolve: a 4-neighbour blur subtracted from the image, which gives
// back the edge contrast the reconstruction of a smaller frame flattens. HDR values are kept (no
// clamp to 1: the scene is still linear and tonemapping follows).
@fragment
fn sharpen_fs(p: PostInput) -> @location(0) vec4<f32> {
    let texel = 1.0 / output_size();
    let c = textureSampleLevel(input_texture, nearest_sampler, p.uv, 0.0);
    let l = textureSampleLevel(input_texture, nearest_sampler, p.uv - vec2<f32>(texel.x, 0.0), 0.0);
    let r = textureSampleLevel(input_texture, nearest_sampler, p.uv + vec2<f32>(texel.x, 0.0), 0.0);
    let u = textureSampleLevel(input_texture, nearest_sampler, p.uv - vec2<f32>(0.0, texel.y), 0.0);
    let d = textureSampleLevel(input_texture, nearest_sampler, p.uv + vec2<f32>(0.0, texel.y), 0.0);
    let blur = (l.rgb + r.rgb + u.rgb + d.rgb) * 0.25;
    return vec4<f32>(max(c.rgb + (c.rgb - blur) * TAA_SHARPEN, vec3<f32>(0.0)), c.a);
}

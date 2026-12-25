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
// history is where the detail comes from (`taa_upscale`): every frame the jitter puts the few samples
// of the small image on other pixels of the big one, and each of them counts by how close it fell.
// `sharpen_fs` then puts back the edge contrast the reconstruction flattens. The scene resolution is
// the input size, so the same module serves both paths; the final copy to the screen follows.
//
// The sub-pixel jitter the scene pass applies is part of both matrices used by `velocity_fs`, so it
// cancels: a still camera produces zero motion and the image converges instead of drifting.

struct Params {
    blend: f32,  // share of the new frame (1 = no history)
    sharpness: f32,  // of `sharpen_fs`, 0..1
}

// Alpha and additive draws do not write depth or velocity. During their resolve the opaque scene
// is available at scene resolution, the previous mask at history resolution (also for upscaling).
@group(0) @binding(5) var taa_opaque: texture_2d<f32>;
@group(0) @binding(6) var taa_previous_mask: texture_2d<f32>;

// Half-width of the variance box, in standard deviations of the 3x3 neighbourhood.
const TAA_GAMMA: f32 = 1.25;
// The same for a still pixel of the upscale: its history knows more than the small image does.
const TAA_GAMMA_STILL: f32 = 3.0;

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

// Catmull-Rom reconstruction of `tex` at `uv` with five filtered taps: the corners of the 4x4 kernel
// weigh next to nothing. The caller keeps the result between the neighbours, against ringing.
fn catmull_rom(tex: texture_2d<f32>, size: vec2<f32>, uv: vec2<f32>) -> vec4<f32> {
    let p = uv * size - vec2<f32>(0.5);
    let base = floor(p);
    let wx = cubic_weight(p.x - base.x);
    let wy = cubic_weight(p.y - base.y);
    let middle = vec2<f32>(wx.y + wx.z, wy.y + wy.z);
    let near = (base - 0.5) / size;
    let at = (base + 0.5 + vec2<f32>(wx.z, wy.z) / middle) / size;
    let far = (base + 2.5) / size;
    let up = middle.x * wy.x;
    let left = wx.x * middle.y;
    let mid = middle.x * middle.y;
    let right = wx.w * middle.y;
    let down = middle.x * wy.w;
    let sum = textureSampleLevel(tex, linear_sampler, vec2<f32>(at.x, near.y), 0.0) * up
        + textureSampleLevel(tex, linear_sampler, vec2<f32>(near.x, at.y), 0.0) * left
        + textureSampleLevel(tex, linear_sampler, at, 0.0) * mid
        + textureSampleLevel(tex, linear_sampler, vec2<f32>(far.x, at.y), 0.0) * right
        + textureSampleLevel(tex, linear_sampler, vec2<f32>(at.x, far.y), 0.0) * down;
    return max(sum / (up + left + mid + right + down), vec4<f32>(0.0));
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

// Temporal upscaling: the resolve target is bigger than its input.
fn taa_upscales() -> bool {
    return output_size().x > input_size().x + 0.5;
}

// Where the point drawn at `uv` of the finished image lies in this frame's jittered one.
fn taa_jittered(uv: vec2<f32>) -> vec2<f32> {
    return uv + select(vec2<f32>(0.0), frame.history_shift.zw * vec2<f32>(0.5, -0.5), taa_upscales());
}

fn taa_upscale(p: PostInput, current_mask: f32) -> vec4<f32> {
    let size = input_size();
    let texel = 1.0 / size;
    let at = taa_jittered(p.uv);
    let input = catmull_rom(input_texture, size, at);
    // Next to a silhouette the image moves with the nearer surface.
    var motion = decode_motion(textureSampleLevel(texture2, nearest_sampler, at, 0.0));
    for (var i = 0; i < 9; i = i + 1) {
        let step = vec2<f32>(f32(i % 3 - 1), f32(i / 3 - 1)) * texel;
        let other = decode_motion(textureSampleLevel(texture2, nearest_sampler, at + step, 0.0));
        if (other.w > 0.5 && other.z > motion.z * 1.02) {
            motion = other;
        }
    }
    let uv = p.uv - motion.xy;
    if (params.blend > 0.999 || motion.w < 0.5 || any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) {
        return input;
    }
    let nearest = (floor(at * size) + 0.5) * texel;
    let before = at - motion.xy + frame.history_shift.xy * vec2<f32>(0.5, -0.5);
    var lo = vec3<f32>(1000000.0);
    var hi = vec3<f32>(0.0);
    var sum = vec3<f32>(0.0);
    var sum2 = vec3<f32>(0.0);
    var seen = false;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let step = vec2<f32>(f32(x), f32(y)) * texel;
            let c = taa_weigh(textureSampleLevel(input_texture, nearest_sampler, clamp(nearest + step, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb);
            lo = min(lo, c);
            hi = max(hi, c);
            sum = sum + c;
            sum2 = sum2 + c * c;
            // A silhouette moves from sample to sample with the jitter. Only a surface that no sample
            // around this place saw a frame ago has just come out from behind another one.
            let old_depth = raw_depth(before + step);
            seen = seen || ((old_depth == 0.0) == (motion.z == 0.0) && !taa_depth_mismatch(old_depth, motion.z));
        }
    }
    let center = clamp(taa_weigh(input.rgb), lo, hi);
    if (!seen) {
        return vec4<f32>(taa_unweigh(center), input.a);
    }
    let mean = sum / 9.0;
    let sigma = sqrt(max(sum2 / 9.0 - mean * mean, vec3<f32>(0.0)));
    let still = 1.0 - smoothstep(0.0, 0.5, length(motion.xy * output_size()));
    let gamma = mix(TAA_GAMMA, TAA_GAMMA_STILL, still);
    let low = max(lo, mean - sigma * gamma);
    let high = min(hi, mean + sigma * gamma);
    let history = taa_weigh(catmull_rom(texture1, output_size(), uv).rgb);
    let clipped = clamp(history, low, high);
    var coverage = current_mask;
    if (pass_info.output_size.z > 0.5) {
        coverage = max(coverage, textureSampleLevel(taa_previous_mask, linear_sampler, uv, 0.0).r);
    }
    let reactive = coverage * smoothstep(0.015, 0.14, length(history - center));
    // How near the closest sample fell to the middle of this pixel, in pixels of the output.
    let miss = (nearest - at) * output_size();
    let far = dot(miss, miss);
    // A still pixel waits for good samples. A moving one loses detail every time its history is
    // resampled, so it lives more on new ones.
    let share = params.blend * mix(0.3 + 5.0 * exp(-far), 0.05 + 3.0 * exp(-3.0 * far), still);
    return vec4<f32>(taa_unweigh(mix(clipped, center, mix(share, 1.0, reactive))), input.a);
}

fn taa_resolve(p: PostInput, current: vec4<f32>, current_mask: f32) -> vec4<f32> {
    let texel = 1.0 / input_size();
    if (taa_upscales()) {
        return taa_upscale(p, current_mask);
    }
    let input = current;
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
    if (mismatch && (pass_info.input_size.w > 0.5 || !taa_coverage_swap(p.uv, motion, shift, old_depth))) {
        return input;
    }
    if (motion.z > 0.0 && !stationary_taa_sample(motion) && taa_crosses_edge(uv, motion.z)) {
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

    let old = textureSampleLevel(texture1, linear_sampler, uv, 0.0);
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
    let at = taa_jittered(p.uv);
    let opaque = textureSampleLevel(taa_opaque, nearest_sampler, at, 0.0).rgb;
    let current = textureSampleLevel(input_texture, nearest_sampler, at, 0.0);
    let mask = smoothstep(0.01, 0.12, length(taa_weigh(current.rgb) - taa_weigh(opaque)));
    return TaaResolved(taa_resolve(p, current, mask), mask);
}

fn sharpen_squeeze(c: vec3<f32>) -> vec3<f32> {
    return c / (1.0 + max(c.r, max(c.g, c.b)));
}

fn sharpen_open(c: vec3<f32>) -> vec3<f32> {
    return c / max(1.0 - max(c.r, max(c.g, c.b)), 0.0001);
}

// Sharpening after the temporal upscale, as strong as the neighbours allow without a halo (the
// sharpening pass of FSR). It works on colours squeezed into 0..1: the scene is still linear and
// brighter than white, tonemapping follows.
@fragment
fn sharpen_fs(p: PostInput) -> @location(0) vec4<f32> {
    let texel = 1.0 / output_size();
    let current = textureSampleLevel(input_texture, nearest_sampler, p.uv, 0.0);
    let c = sharpen_squeeze(current.rgb);
    let l = sharpen_squeeze(textureSampleLevel(input_texture, nearest_sampler, p.uv - vec2<f32>(texel.x, 0.0), 0.0).rgb);
    let r = sharpen_squeeze(textureSampleLevel(input_texture, nearest_sampler, p.uv + vec2<f32>(texel.x, 0.0), 0.0).rgb);
    let u = sharpen_squeeze(textureSampleLevel(input_texture, nearest_sampler, p.uv - vec2<f32>(0.0, texel.y), 0.0).rgb);
    let d = sharpen_squeeze(textureSampleLevel(input_texture, nearest_sampler, p.uv + vec2<f32>(0.0, texel.y), 0.0).rgb);
    let low = min(min(l, r), min(u, d));
    let high = max(max(l, r), max(u, d));
    let to_black = low / max(4.0 * high, vec3<f32>(0.00001));
    let to_white = (vec3<f32>(1.0) - high) / min(4.0 * low - 4.0, vec3<f32>(-0.00001));
    let lobes = max(-to_black, to_white);
    let strength = exp2(-2.0 * (1.0 - params.sharpness)) * step(0.001, params.sharpness);
    let lobe = clamp(max(lobes.r, max(lobes.g, lobes.b)), -0.1875, 0.0) * strength;
    let sharp = clamp((lobe * (l + r + u + d) + c) / (4.0 * lobe + 1.0), vec3<f32>(0.0), vec3<f32>(0.99995));
    return vec4<f32>(sharpen_open(sharp), current.a);
}

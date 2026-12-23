// ─── Sky ───────────────────────────────────────────────────────

// Sky cubemap (a 1x1 white cube when the scene has none) and its trilinear sampler.
@group(0) @binding(3) var spark_sky_cube: texture_cube<f32>;
@group(0) @binding(4) var spark_sky_sampler: sampler;

// Sky color (linear) seen in world direction `dir`: the top / bottom gradient with the cubemap
// blended over it. `blur` 0 = sharp, 1 = the blurriest cubemap mip (rough reflections, ambient).
// Black when the scene has no sky.
fn sky_color(dir: vec3<f32>, blur: f32) -> vec3<f32> {
    let d = normalize(dir);
    var c = mix(frame.sky_bottom.rgb, frame.sky_top.rgb, clamp(d.y * 0.5 + 0.5, 0.0, 1.0));
    if (frame.sky.y > 0.0) {
        let lod = clamp(blur, 0.0, 1.0) * max(frame.sky.w - 1.0, 0.0);
        c = mix(c, textureSampleLevel(spark_sky_cube, spark_sky_sampler, d, lod).rgb, frame.sky.y);
    }
    return c * frame.sky.x;
}

// Ambient (indirect) light arriving at a surface with normal `n`: the sky when sky lighting is on,
// otherwise the scene's flat ambient color.
fn ambient_light(n: vec3<f32>) -> vec3<f32> {
    if (frame.sky.z > 0.0) {
        return sky_color(n, 1.0) * frame.sky.z;
    }
    return frame.ambient.rgb;
}

// ─── Image-based lighting (see ibl.rs) ─────────────────────────

// The scene sky prefiltered on the CPU: irradiance / PI, GGX-prefiltered specular (one mip per
// roughness level) and the split-sum BRDF lookup table. Sampled with the sky sampler.
@group(0) @binding(7) var spark_ibl_diffuse: texture_cube<f32>;
@group(0) @binding(8) var spark_ibl_specular: texture_cube<f32>;
@group(0) @binding(9) var spark_ibl_brdf: texture_2d<f32>;

// Sky irradiance / PI arriving at a surface with normal `n`: multiply it by the albedo (a Lambert
// surface needs no other factor). Falls back to the gradient / cubemap sky without the maps.
fn ibl_diffuse(n: vec3<f32>) -> vec3<f32> {
    if (frame.ibl.x <= 0.0) {
        return sky_color(n, 1.0);
    }
    return textureSampleLevel(spark_ibl_diffuse, spark_sky_sampler, normalize(n), 0.0).rgb;
}

// Sky arriving from the reflection direction `r`, prefiltered to `roughness` (0 = mirror).
fn ibl_specular(r: vec3<f32>, roughness: f32) -> vec3<f32> {
    if (frame.ibl.x <= 0.0) {
        return sky_color(r, sqrt(clamp(roughness, 0.0, 1.0)));
    }
    let lod = clamp(roughness, 0.0, 1.0) * max(frame.ibl.x - 1.0, 0.0);
    return textureSampleLevel(spark_ibl_specular, spark_sky_sampler, normalize(r), lod).rgb;
}

// Split-sum environment BRDF: `F0 * A + B` scales an `ibl_specular` sample.
// x = NdotV, y = roughness (both in 0..1). From the CPU-generated lookup table.
fn ibl_brdf(n_dot_v: f32, roughness: f32) -> vec2<f32> {
    let uv = clamp(vec2<f32>(n_dot_v, roughness), vec2<f32>(0.0), vec2<f32>(1.0));
    return textureSampleLevel(spark_ibl_brdf, spark_sky_sampler, uv, 0.0).rg;
}

// Light reflected towards the camera by a surface with `r` = reflection direction: the prefiltered
// sky when the maps exist, else the gradient / cubemap with a roughness-driven blur.
fn ambient_reflection(r: vec3<f32>, roughness: f32) -> vec3<f32> {
    if (frame.sky.z > 0.0) {
        return ibl_specular(r, roughness) * frame.sky.z;
    }
    return frame.ambient.rgb;
}

// ─── Reflection probes (see crates/spark-render/src/probes.rs) ───

// Box-shaped scene captures: each record is one probe and its six prefiltered cube faces live in six consecutive
// layers of the cube array. Records are compacted in slot order; the array layers stay in place.
struct ReflectionProbe {
    position: vec4<f32>, // xyz = box centre (m), w = cube-array slot
    extents: vec4<f32>,  // xyz = box half extents (m), w = blend (0 = the probe does not apply)
    box_from_capture: vec4<f32>, // xyz = live box centre minus the origin of the published cube
};
@group(0) @binding(18) var<uniform> spark_reflection_probes: array<ReflectionProbe, 32>;
@group(0) @binding(19) var spark_probe_cube: texture_cube_array<f32>;

// Last mip of a 32x32 probe cube: 6 levels (32, 16, 8, 4, 2, 1).
const SPARK_PROBE_MIPS: f32 = 5.0;

// Where a ray leaving `local` (from the box centre) leaves the box: the direction that samples the cube, which is what
// keeps a reflection anchored to the room instead of to the probe. `half` is the box half extent on each axis.
fn probe_box_direction(local: vec3<f32>, half: vec3<f32>, dir: vec3<f32>, box_from_capture: vec3<f32>) -> vec3<f32> {
    let axis = abs(dir);
    // Distance to the +-half wall along each axis; a nearly zero component would divide by zero, so it is made large
    // instead (the smallest real exit wins the min below).
    let exit = select(vec3<f32>(1e30), (half - local * sign(dir)) / max(axis, vec3<f32>(1e-6)), axis > vec3<f32>(1e-6));
    let distance = min(exit.x, min(exit.y, exit.z));
    // Coverage and intersection follow the live box, but sample from where these faces were rendered.
    return normalize(local + dir * distance + box_from_capture);
}

// Reflection of the environment seen at `world_pos` along `r`, prefiltered to `roughness`: the scene sky with the
// reflection probes whose box contains the point blended over it, in slot order.
// How much of the sky the surface sees, known where its light is baked: no sky shines in a cellar.
var<private> spark_sky_seen: f32 = 1.0;

fn probe_specular(world_pos: vec3<f32>, r: vec3<f32>, roughness: f32) -> vec3<f32> {
    var env = ambient_reflection(r, roughness) * spark_sky_seen;
    let count = min(frame.light_count.z, 32u);
    let lod = clamp(roughness, 0.0, 1.0) * SPARK_PROBE_MIPS;
    for (var i = 0u; i < count; i = i + 1u) {
        let probe = spark_reflection_probes[i];
        let blend = probe.extents.w;
        if (blend <= 0.0) {
            continue;
        }
        let local = world_pos - probe.position.xyz;
        if (any(abs(local) > probe.extents.xyz)) {
            continue;
        }
        let dir = probe_box_direction(local, probe.extents.xyz, r, probe.box_from_capture.xyz);
        // The record may have moved past holes; position.w is the stable cube-array slot.
        let cube = textureSampleLevel(spark_probe_cube, spark_sky_sampler, dir, i32(probe.position.w), lod).rgb;
        env = mix(env, cube, clamp(blend, 0.0, 1.0));
    }
    return env;
}

// ─── Screen-space reflections (see crates/spark-render/src/ssr.rs) ───

// Last frame's resolved scene color (HDR, before post) and depth (reversed: 1 = near, 0 = far).
@group(0) @binding(11) var spark_ssr_color: texture_2d<f32>;
@group(0) @binding(12) var spark_ssr_depth: texture_depth_2d;

// Steps along one reflection ray; the jitter per pixel turns the banding of a coarse step into noise TAA resolves.
const SPARK_SSR_STEPS: u32 = 32u;
// Each march step is this much longer than the one before (see `ssr_trace`).
const SPARK_SSR_GROWTH: f32 = 1.12;
// Rougher surfaces than this reflect only the prefiltered sky: a screen trace would be a blurry lie.
const SPARK_SSR_MAX_ROUGHNESS: f32 = 0.4;

// Hits closer than this many pixels to where the ray left are the surface itself, not a reflection.
const SPARK_SSR_SELF_PIXELS: f32 = 6.0;

// View distance of a reversed-Z depth value, with the camera's near and far planes.
fn spark_ssr_linear(raw: f32) -> f32 {
    let near = frame.camera.x;
    let far = frame.camera.y;
    if (frame.proj[3][3] > 0.5) {
        return far - raw * (far - near);
    }
    return far * near / (near + raw * (far - near));
}

// History was rendered with the previous jitter. The correction is a translation in NDC, so
// its contribution in clip space scales with w, not a constant offset in the last matrix column.
fn spark_history_clip(p: vec3<f32>) -> vec4<f32> {
    let clip = frame.prev_view_proj * vec4<f32>(p, 1.0);
    return vec4<f32>(clip.xy + frame.history_shift.xy * clip.w, clip.zw);
}

// The reflection of world point `p` along direction `r`, found in last frame's image: rgb = color, a = confidence
// (0 = no hit, use the sky). Off (a = 0) while `graphics.ssr` is 0 or no frame is in the history yet.
fn ssr_trace(world_pos: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32) -> vec4<f32> {
    let strength = frame.ibl.y;
    if (strength <= 0.0 || roughness > SPARK_SSR_MAX_ROUGHNESS) {
        return vec4<f32>(0.0);
    }
    let size = vec2<f32>(textureDimensions(spark_ssr_depth));
    let max_distance = frame.ibl.z;
    // The camera rows define the screen ray through a history sample. No per-fragment
    // Gauss-Jordan inverse: its indexed row swaps also break the DX12 fallback compiler (FXC).
    let rows = transpose(frame.prev_view_proj);
    // Steps grow geometrically: short near the surface, where a reflection of the ground under a sphere or of a wall
    // next to a box is centimetres away and an even step would jump past it, long towards `max_distance`. The first
    // step is chosen so the steps add up to `max_distance`.
    var step = max_distance * (SPARK_SSR_GROWTH - 1.0) / (pow(SPARK_SSR_GROWTH, f32(SPARK_SSR_STEPS)) - 1.0);
    // Start off the surface so the ray does not hit the pixel it leaves from.
    let p = world_pos + n * (0.02 + 0.002 * distance(world_pos, frame.camera_pos.xyz));
    // Per-pixel jitter that changes every frame, so TAA averages the step banding away instead of freezing it as noise.
    let jitter = spark_hash_world(p, u32(frame.time.w));
    var t = step * (0.5 + jitter);
    var prev_t = 0.0;
    // Where the ray starts on last frame's screen: a "hit" a few pixels from there is the surface finding itself
    // (a curved surface marched at a grazing angle), which shows as speckle of the surface's own colour.
    let start_clip = spark_history_clip(world_pos);
    let start_px = vec2<f32>(start_clip.x / start_clip.w * 0.5 + 0.5, 0.5 - start_clip.y / start_clip.w * 0.5) * size;
    for (var i = 0u; i < SPARK_SSR_STEPS; i = i + 1u) {
        let q = p + r * t;
        let clip = spark_history_clip(q);
        if (clip.w <= 1e-4) {
            break;
        }
        let ndc = clip.xyz / clip.w;
        let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        if (any(uv <= vec2<f32>(0.0)) || any(uv >= vec2<f32>(1.0))) {
            break;
        }
        let px = clamp(vec2<i32>(uv * size), vec2<i32>(0), vec2<i32>(size) - vec2<i32>(1));
        let scene_raw = textureLoad(spark_ssr_depth, px, 0);
        // Reversed depth: a smaller value is farther. The ray is behind the stored surface once it is farther.
        if (scene_raw > 0.0 && ndc.z < scene_raw) {
            let gap = spark_ssr_linear(ndc.z) - spark_ssr_linear(scene_raw);
            // A ray that is behind a stored surface has either crossed it (a thin surface, `gap` small) or is
            // passing behind an opaque object (`gap` large). Both end the trace on that surface's colour: continuing
            // lets the ray re-emerge past the object and pick a wrong surface further on (the ripple under a
            // reflective sphere). Acceptor weight falls smoothly with `gap` instead of cutting at a threshold: a hard
            // cut makes neighbouring pixels land on opposite sides, and the hit / sky contrast is speckle no TAA can
            // settle. Never reaching zero also means the ray always terminates here instead of marching on.
            let thickness = step * 1.5 + 0.1;
            let off_self = distance(uv * size, start_px) > SPARK_SSR_SELF_PIXELS;
            // Rebuild the stored surface point. A hit that lies behind the start point's tangent plane is the same
            // object's silhouette (a sphere's lower half reflecting past its own rim), not an occluder: the ray leaves
            // the surface outwards, so screen depth only sees the front face again. Passing those pixels on makes
            // their reflection reach the floor instead of dropping to the sky, which is the salt-and-pepper on a
            // smooth sphere. A real occluder sits on the outside of the tangent plane and still ends the ray.
            // Undo only the jitter correction for these rows. A point on this pixel satisfies
            // X - uW = Y - vW = 0, so the two plane normals give the ray for either projection.
            // From q, its intersection with Z - scene_raw * W = 0 lies at numerator / denominator.
            // Test the side of the tangent plane without dividing or materialising a distant point.
            let xy = ndc.xy - frame.history_shift.xy;
            let ray = cross(rows[0].xyz - xy.x * rows[3].xyz, rows[1].xyz - xy.y * rows[3].xyz);
            let denominator = dot(rows[2].xyz - scene_raw * rows[3].xyz, ray);
            let numerator = scene_raw * clip.w - clip.z;
            let side = dot(q - world_pos, n) * denominator + dot(ray, n) * numerator;
            let self_side = denominator == 0.0 || (denominator > 0.0 && side < 0.0) || (denominator < 0.0 && side > 0.0);
            if (off_self && !self_side) {
                let accept = min(1.0, thickness * 3.0 / max(gap, 1e-4));
                // Refine between the last point in front and this one: a hit at step precision smears the reflection.
                var lo = prev_t;
                var hi = t;
                for (var k = 0u; k < 5u; k = k + 1u) {
                    let mid = 0.5 * (lo + hi);
                    let mc = spark_history_clip(p + r * mid);
                    let mn = mc.xyz / mc.w;
                    let muv = vec2<f32>(mn.x * 0.5 + 0.5, 0.5 - mn.y * 0.5);
                    let mpx = clamp(vec2<i32>(muv * size), vec2<i32>(0), vec2<i32>(size) - vec2<i32>(1));
                    if (mn.z < textureLoad(spark_ssr_depth, mpx, 0)) {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                let hc = spark_history_clip(p + r * hi);
                let hn = hc.xy / hc.w;
                let uv = clamp(vec2<f32>(hn.x * 0.5 + 0.5, 0.5 - hn.y * 0.5), vec2<f32>(0.0), vec2<f32>(1.0));
                let color = textureSampleLevel(spark_ssr_color, spark_sky_sampler, uv, 0.0).rgb;
                let edge = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
                let screen_fade = smoothstep(0.0, 0.1, edge);
                let distance_fade = 1.0 - smoothstep(0.6, 1.0, t / max_distance);
                let rough_fade = 1.0 - smoothstep(SPARK_SSR_MAX_ROUGHNESS * 0.3, SPARK_SSR_MAX_ROUGHNESS, roughness);
                return vec4<f32>(color, strength * screen_fade * distance_fade * rough_fade * accept);
            }
        }
        prev_t = t;
        step = step * SPARK_SSR_GROWTH;
        t = t + step * (0.5 + jitter);
    }
    return vec4<f32>(0.0);
}

// ─── Screen-space global illumination (crates/spark-render/src/ssgi.rs) ───

// Last frame's bounce light at half resolution: rgb = light of the surfaces the bounce rays hit, a = share that hit.
@group(0) @binding(15) var spark_gi: texture_2d<f32>;

// ─── Transmission (crates/spark-render/src/transmission.rs) ───

// This frame's opaque scene color, copied after the opaque pass and mip-chained by roughness: transmissive surfaces
// sample it (see `transmission_shade` in surface.wgsl). 1x1 while nothing transmissive is drawn.
@group(0) @binding(16) var spark_transmission_color: texture_2d<f32>;

// Light arriving at `world_pos` from nearby surfaces on screen, read where this point was last frame: rgb = bounce light,
// a = share of bounce rays that hit times the strength (0 = off). The caller swaps that share of the sky's diffuse light
// for it, which also darkens creases the sky cannot reach.
fn ssgi_gather(world_pos: vec3<f32>, n: vec3<f32>) -> vec4<f32> {
    let strength = frame.gi.x;
    if (strength <= 0.0) {
        return vec4<f32>(0.0);
    }
    let clip = spark_history_clip(world_pos);
    if (clip.w <= 1e-4) {
        return vec4<f32>(0.0);
    }
    let ndc = clip.xy / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    // A point that was just off screen (the camera moved back or turned) keeps the light of the nearest edge, fading out over
    // a tenth of the screen: a hard cut shows as a strip along the border.
    let outside = max(abs(uv.x - 0.5), abs(uv.y - 0.5)) - 0.5;
    let fade = 1.0 - smoothstep(0.0, 0.1, outside);
    if (fade <= 0.0) {
        return vec4<f32>(0.0);
    }
    let half_texel = 0.5 / vec2<f32>(textureDimensions(spark_gi));
    let gi = textureSampleLevel(spark_gi, spark_sky_sampler, clamp(uv, half_texel, vec2<f32>(1.0) - half_texel), 0.0);
    // The target holds premultiplied light, which is what filtering needs.
    return vec4<f32>(gi.rgb / max(gi.a, 1e-4), gi.a * strength * fade);
}

// ─── Diffuse irradiance probes (crates/spark-render/src/gi_probes.rs) ───

// A grid of probes, five texels per probe in z, laid out as (c0.rgb, mean+X), (c1.rgb, mean-X), (c2.rgb, mean+Y),
// (c3.rgb, mean-Y), (mean+Z, mean-Z, valid, -): irradiance / PI is c0 + c1*n.x + c2*n.y + c3*n.z, the visibility term
// is the directional depth cube.
@group(0) @binding(17) var spark_probes: texture_3d<f32>;

// Mirrors BoxRecord in gi_probes.rs. Shared atlas capacity: 32³ cells, five 32×32
// planes for each page of 1024 cells. A box can start at any cell, not just a page boundary.
struct SparkGiBox {
    min_strength: vec4<f32>,
    counts_spacing: vec4<f32>,
    max_offset: vec4<f32>,
}
@group(0) @binding(20) var<uniform> spark_gi_boxes: array<SparkGiBox, 4>;

const PROBE_TEXELS: i32 = 5;
// Width of a direction's depth moment relative to its mean, for the visibility falloff (mirrors `gi_probes.rs`).
const PROBE_DEPTH_SPREAD: f32 = 0.25;
const PROBE_MIN_SPREAD: f32 = 0.05;

struct ProbeTap {
    irradiance: vec3<f32>,
    means: array<f32, 6>,
    valid: f32,
}

// One probe's irradiance and six directional depth means at a packed index for normal `n`.
fn probe_tap(index: i32, n: vec3<f32>) -> ProbeTap {
    let coord = vec3<i32>(index % 32, (index / 32) % 32, index / 1024);
    let z = coord.z * PROBE_TEXELS;
    let t0 = textureLoad(spark_probes, vec3<i32>(coord.x, coord.y, z), 0);
    let t1 = textureLoad(spark_probes, vec3<i32>(coord.x, coord.y, z + 1), 0);
    let t2 = textureLoad(spark_probes, vec3<i32>(coord.x, coord.y, z + 2), 0);
    let t3 = textureLoad(spark_probes, vec3<i32>(coord.x, coord.y, z + 3), 0);
    let t4 = textureLoad(spark_probes, vec3<i32>(coord.x, coord.y, z + 4), 0);
    let e = t0.rgb + t1.rgb * n.x + t2.rgb * n.y + t3.rgb * n.z;
    return ProbeTap(max(e, vec3<f32>(0.0)), array<f32, 6>(t0.a, t1.a, t2.a, t3.a, t4.r, t4.g), t4.b);
}

// Index of the ambient-cube direction closest to `v`: +X, -X, +Y, -Y, +Z, -Z.
fn probe_direction(v: vec3<f32>) -> u32 {
    let a = abs(v);
    if (a.x >= a.y && a.x >= a.z) {
        return select(1u, 0u, v.x >= 0.0);
    }
    if (a.y >= a.z) {
        return select(3u, 2u, v.y >= 0.0);
    }
    return select(5u, 4u, v.z >= 0.0);
}

// DDGI-style visibility: a surface farther from the probe than the mean hit distance along its direction is likely
// behind an occluder, so its light is weighted down instead of leaking through a thin wall.
fn probe_visibility(mean: f32, dist: f32) -> f32 {
    if (mean <= 0.0) {
        return 0.0;
    }
    if (dist <= mean) {
        return 1.0;
    }
    let spread = max(mean * PROBE_DEPTH_SPREAD, PROBE_MIN_SPREAD);
    let variance = spread * spread;
    let d = dist - mean;
    return variance / (variance + d * d);
}

// Diffuse light bounced by nearby geometry (off screen included), trilinearly from the probe grid: rgb = irradiance /
// PI, a = share of the eight probes that are valid and visible (0 = the grid is off or has not gathered here yet).
fn spark_sample_gi_grid(world_pos: vec3<f32>, n: vec3<f32>, origin: vec4<f32>, info: vec4<f32>, offset: i32) -> vec4<f32> {
    let strength = origin.w;
    if (strength <= 0.0) {
        return vec4<f32>(0.0);
    }
    let counts = info.xyz;
    let spacing = info.w;
    let last = max(counts - vec3<f32>(1.0), vec3<f32>(0.0));
    let p = clamp((world_pos - origin.xyz) / spacing, vec3<f32>(0.0), last);
    let base = vec3<i32>(floor(p));
    let next = vec3<i32>(min(vec3<f32>(base) + vec3<f32>(1.0), last));
    let f = p - vec3<f32>(base);
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var k = 0u; k < 8u; k = k + 1u) {
        let use_x = (k & 1u) != 0u;
        let use_y = (k & 2u) != 0u;
        let use_z = (k & 4u) != 0u;
        let coord = vec3<i32>(select(base.x, next.x, use_x), select(base.y, next.y, use_y), select(base.z, next.z, use_z));
        let corner = select(vec3<f32>(1.0) - f, f, vec3<bool>(use_x, use_y, use_z));
        let trilinear = corner.x * corner.y * corner.z;
        let index = offset + (coord.z * i32(counts.y) + coord.y) * i32(counts.x) + coord.x;
        let tap = probe_tap(index, n);
        let probe_pos = origin.xyz + vec3<f32>(coord) * spacing;
        let to_surface = world_pos - probe_pos;
        let vis = probe_visibility(tap.means[probe_direction(to_surface)], length(to_surface));
        let w = trilinear * vis * tap.valid;
        sum = sum + tap.irradiance * w;
        weight = weight + w;
    }
    if (weight <= 1e-4) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(sum / weight, clamp(weight, 0.0, 1.0) * strength);
}

fn probe_irradiance(world_pos: vec3<f32>, n: vec3<f32>) -> vec4<f32> {
    let count = frame.light_count.w;
    if (count == 0u) {
        return spark_sample_gi_grid(world_pos, n, frame.probes, frame.probes_info, 0);
    }
    // Closed boundaries keep a floor at min.y lit. Within overlaps, use the distance to
    // the nearest face in probe spacings and normalize; a duplicated room is not twice as bright.
    var radiance = vec3<f32>(0.0);
    var visibility = 0.0;
    var total = 0.0;
    for (var i = 0u; i < count; i = i + 1u) {
        let region = spark_gi_boxes[i];
        let edge = min(world_pos - region.min_strength.xyz, region.max_offset.xyz - world_pos);
        let inside = min(edge.x, min(edge.y, edge.z));
        if (inside < 0.0) {
            continue;
        }
        let tap = spark_sample_gi_grid(world_pos, n, region.min_strength, region.counts_spacing, i32(region.max_offset.w));
        if (tap.a > 0.0) {
            let share = clamp(inside / region.counts_spacing.w, 0.001, 1.0);
            radiance = radiance + tap.rgb * (share * tap.a);
            visibility = visibility + share * tap.a;
            total = total + share;
        }
    }
    if (visibility <= 0.0) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(radiance / visibility, visibility / total);
}

// ─── Contact shadows (the SSR history's depth) ───

// Steps along a contact shadow ray: it is short, so a few steps find the small occluders it is for.
const SPARK_CONTACT_STEPS: u32 = 10u;
// Thicker than this (m) behind a stored surface, the ray has passed behind the object instead of into it.
const SPARK_CONTACT_THICKNESS: f32 = 0.15;

// How much direct light reaches `world_pos` past nearby geometry on screen: 1 = lit, 1 - strength = in a contact shadow.
fn contact_shadow(world_pos: vec3<f32>, n: vec3<f32>, direction: vec3<f32>, ray_length: f32, local_lamp: bool) -> f32 {
    let strength = frame.gi.z;
    if (strength <= 0.0) {
        return 1.0;
    }
    let size = vec2<f32>(textureDimensions(spark_ssr_depth));
    let step = ray_length / f32(SPARK_CONTACT_STEPS);
    let p = world_pos + n * (0.01 + 0.001 * distance(world_pos, frame.camera_pos.xyz));
    var jitter = spark_hash_world(world_pos, u32(frame.time.w) ^ 0x9e3779b9u);
    if (local_lamp) {
        // Interleave strata across neighbouring pixels. A fixed phase for the whole screen
        // projects the same silhouette sixteen times; a frame-dependent phase sparkles without TAA.
        let clip = frame.view_proj * vec4<f32>(world_pos, 1.0);
        let pixel = floor((clip.xy / max(clip.w, 1e-5) * vec2<f32>(0.5, -0.5) + 0.5) * size);
        jitter = fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
    }
    var t = step * (0.5 + jitter);
    let samples = select(SPARK_CONTACT_STEPS, 16u, local_lamp);
    var occlusion = 0.0;
    for (var i = 0u; i < samples; i = i + 1u) {
        // A lamp has a finite endpoint. Use stable, closely spaced samples at the
        // receiver so the foot of a short shadow does not sparkle between frames.
        if (local_lamp) {
            let u = (f32(i) + jitter) / f32(samples);
            t = ray_length * u * (0.5 + 0.5 * u);
        }
        let clip = spark_history_clip(p + direction * t);
        if (clip.w <= 1e-4) {
            break;
        }
        let ndc = clip.xyz / clip.w;
        let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        if (ndc.z < 0.0 || ndc.z > 1.0 || any(uv <= vec2<f32>(0.0)) || any(uv >= vec2<f32>(1.0))) {
            break;
        }
        let px = clamp(vec2<i32>(uv * size), vec2<i32>(0), vec2<i32>(size) - vec2<i32>(1));
        let scene_raw = textureLoad(spark_ssr_depth, px, 0);
        if (scene_raw > 0.0 && ndc.z < scene_raw) {
            let gap = spark_ssr_linear(ndc.z) - spark_ssr_linear(scene_raw);
            if (gap < SPARK_CONTACT_THICKNESS) {
                if (local_lamp) {
                    let fade = 1.0 - smoothstep(0.0, ray_length, t);
                    // Integrate a soft depth interval. A single binary hit projects
                    // a separate dark silhouette at each discrete sample distance.
                    let weight = smoothstep(0.0, 0.035, gap) * (1.0 - smoothstep(0.06, SPARK_CONTACT_THICKNESS, gap));
                    occlusion += (1.0 - occlusion) * weight * fade * 0.38;
                    continue;
                }
                // Fade out towards the end of the ray so the shadow has no hard cut-off.
                return 1.0 - strength * (1.0 - f32(i) / f32(SPARK_CONTACT_STEPS));
            }
        }
        t = t + step;
    }
    return 1.0 - strength * occlusion;
}

// ─── Lamps in the fog ───

// Visible point / spot lights of this frame (a storage buffer): the first `frame.light_count.x` entries are valid,
// closest first. Kept out of the frame uniform so moving one light does not re-upload the whole block.
@group(0) @binding(6) var<storage, read> lights: array<Light>;
// The same shadow maps are used for surface illumination and scattering in front of geometry or sky.
@group(0) @binding(2) var spark_shadow_sampler: sampler_comparison;
// Shadow atlas of the lamps (crates/spark-render/src/lamp_shadows.rs): pages of tiles, one tile per spot light and six
// per point or rectangle light.
@group(0) @binding(5) var spark_light_shadow_map: texture_depth_2d_array;
// Pictures of decals, light cookies and light profiles, one per layer.
@group(0) @binding(14) var spark_images: texture_2d_array<f32>;
// Lamp faces (six vectors each), then decals (see `spark_decal` in surface.wgsl).
@group(0) @binding(21) var<storage, read> spark_records: array<vec4<f32>>;

struct SparkLampFace {
    view_proj: mat4x4<f32>,
    tile: vec4<f32>,  // corner u, v and side in the page (0..1), page
    info: vec4<f32>,  // one pixel in tile units, tangent of the half opening
};

fn spark_lamp_face(index: u32) -> SparkLampFace {
    let at = index * 6u;
    return SparkLampFace(
        mat4x4<f32>(spark_records[at], spark_records[at + 1u], spark_records[at + 2u], spark_records[at + 3u]),
        spark_records[at + 4u],
        spark_records[at + 5u],
    );
}

// The shadow face of lamp `li` that sees `p`. Only for lights with a shadow map (params.y > 0).
fn spark_lamp_face_index(li: Light, p: vec3<f32>) -> u32 {
    let first = u32(li.params.y + 0.5) - 1u;
    if (li.params.z < 0.5) {
        return first;
    }
    let d = p - li.position.xyz;
    let a = abs(d);
    if (a.x >= a.y && a.x >= a.z) {
        return first + select(1u, 0u, d.x > 0.0);
    }
    if (a.y >= a.z) {
        return first + select(3u, 2u, d.y > 0.0);
    }
    return first + select(5u, 4u, d.z > 0.0);
}

// Color the light's cookie and profile let through in direction `d` (unit length, from the lamp to the point).
fn spark_lamp_picture(li: Light, d: vec3<f32>) -> vec3<f32> {
    if (li.extra.y + li.extra.z == 0u) {
        return vec3<f32>(1.0);
    }
    let axis = li.direction.xyz;
    let local = vec3<f32>(dot(d, li.right.xyz), dot(d, cross(li.right.xyz, axis)), dot(d, axis));
    var rgb = vec3<f32>(1.0);
    if (li.extra.y > 0u) {
        var uv: vec2<f32>;
        if (li.color.w > 0.5 && li.color.w < 1.5) {
            // A spot throws the picture across its cone like a projector.
            let c = max(li.direction.w, 0.05);
            let open = sqrt(max(1.0 - c * c, 1e-6)) / c;
            uv = vec2<f32>(local.x, -local.y) / (max(local.z, 1e-3) * open) * 0.5 + 0.5;
        } else {
            // Other lights are wrapped in it like a lampshade: a panorama whose middle is the light's direction.
            uv = vec2<f32>(atan2(local.x, local.z) * 0.15915494 + 0.5, acos(clamp(local.y, -1.0, 1.0)) * 0.31830989);
        }
        let texel = textureSampleLevel(spark_images, spark_sky_sampler, uv, i32(li.extra.y) - 1, 0.0);
        rgb = texel.rgb * texel.a;
    }
    if (li.extra.z > 0u) {
        let uv = vec2<f32>(fract(atan2(local.y, local.x) * 0.15915494), acos(clamp(local.z, -1.0, 1.0)) * 0.31830989);
        rgb = rgb * textureSampleLevel(spark_images, spark_sky_sampler, uv, i32(li.extra.z) - 1, 0.0).rgb;
    }
    return rgb;
}

// ─── Water around the camera and light on its floor (crates/spark-core/src/water.rs) ───

// This frame's opaque depth, copied for the water surface (reversed: 0 = far).
@group(0) @binding(22) var spark_opaque_depth: texture_depth_2d;

// The light a body of water of this color sends back.
fn spark_water_glow(color: vec3<f32>) -> vec3<f32> {
    let sun = max(-normalize(frame.sun_dir.xyz).y, 0.0);
    return color * (ambient_light(vec3<f32>(0.0, 1.0, 0.0)) + frame.sun_color.rgb * sun * 0.3);
}

// What is left of a color seen from inside the water, `ray` away from the camera.
fn spark_under_water(rgb: vec3<f32>, ray: vec3<f32>) -> vec3<f32> {
    if (frame.water_min.w < 0.5) {
        return rgb;
    }
    let eye = frame.camera_pos.xyz;
    let d = select(ray, vec3<f32>(1e-6), abs(ray) < vec3<f32>(1e-6));
    let out = max((frame.water_min.xyz - eye) / d, (frame.water_max.xyz - eye) / d);
    let path = clamp(min(out.x, min(out.y, out.z)), 0.0, 1.0) * length(ray);
    let keep = exp(-frame.water_absorb.rgb * path);
    return rgb * keep + spark_water_glow(frame.water_color.rgb) * (1.0 - keep);
}

// Sunlight at a point under water: dimmed on its way down and gathered into moving lines.
fn spark_sun_in_water(p: vec3<f32>) -> vec3<f32> {
    if (frame.water_absorb.w < 0.5 || any(p < frame.water_min.xyz) || any(p > frame.water_max.xyz)) {
        return vec3<f32>(1.0);
    }
    let l = normalize(-frame.sun_dir.xyz);
    let down = frame.water_max.y - p.y;
    var light = exp(-frame.water_absorb.rgb * down * 0.6);
    let strength = frame.water_color.w * smoothstep(0.0, 0.4, down) * exp(-down * 0.12);
    let away = distance(p, frame.camera_pos.xyz);
    if (strength > 0.001 && away < 120.0) {
        // Along the sun, so the lines run over walls too. Folding the coordinates a few times gives the closed cells.
        // The pattern repeats after 1024 m, a step of the world's origin.
        let at = (p.xz + l.xz * (down / max(l.y, 0.25))) * (147.0 * 6.2831853 / 1024.0);
        let t = frame.water_max.w * 0.7;
        var q = at;
        var c = 0.0;
        for (var i = 0; i < 4; i = i + 1) {
            let s = t * (1.0 - 0.3 * f32(i));
            q = at + vec2<f32>(cos(s - q.x) + sin(s + q.y), sin(s - q.y) + cos(s + q.x));
            c = c + 1.0 / max(length(vec2<f32>(sin(q.x + s), cos(q.y + s))), 0.12);
        }
        let lines = pow(clamp(c * 0.25 / 2.6, 0.0, 2.2), 3.0);
        light = light * mix(1.0, 0.65 + lines, strength * (1.0 - smoothstep(60.0, 120.0, away)));
    }
    return light;
}

// ─── The shadow of the clouds (crates/spark-render/src/clouds.rs) ───

// The light that gets through, on the plane of their lower side around the camera.
@group(0) @binding(25) var spark_cloud_shadow: texture_2d<f32>;

// How much of the sun the clouds (`graphics.clouds`) leave for a point: 1 = all of it.
fn cloud_shadow(p: vec3<f32>) -> f32 {
    if (frame.clouds.w <= 0.0) {
        return 1.0;
    }
    let l = normalize(-frame.sun_dir.xyz);
    let up = (frame.clouds_layer.x - p.y) / max(l.y, 0.05);
    let uv = (p.xz + l.xz * up - frame.clouds.xy) * frame.clouds.z + 0.5;
    let light = textureSampleLevel(spark_cloud_shadow, spark_sky_sampler, uv, 0.0).r;
    // Outside the map, and high in the clouds, there is no shadow.
    let edge = max(abs(uv.x - 0.5), abs(uv.y - 0.5));
    let above = clamp((p.y - frame.clouds_layer.x) / max(frame.clouds_layer.y - frame.clouds_layer.x, 1.0), 0.0, 1.0);
    let strength = frame.clouds.w * (1.0 - smoothstep(0.4, 0.5, edge)) * (1.0 - above);
    return mix(1.0, light, strength);
}

// ─── Local fog (crates/spark-core/src/zones.rs) ───

// Four Gauss points: exact for the density polynomials below.
const SPARK_GAUSS_X: array<f32, 4> = array<f32, 4>(-0.8611363, -0.3399810, 0.3399810, 0.8611363);
const SPARK_GAUSS_W: array<f32, 4> = array<f32, 4>(0.1739274, 0.3260726, 0.3260726, 0.1739274);

// The clouds of fog between the camera and the point `ray` away from it, farthest first, over `rgb`.
fn local_fog(rgb: vec3<f32>, ray: vec3<f32>) -> vec3<f32> {
    let count = min(u32(frame.fog_height.w), 64u);
    if (count == 0u) {
        return rgb;
    }
    var out = rgb;
    let len = length(ray);
    let eye = vec4<f32>(frame.camera_pos.xyz, 1.0);
    for (var i = 0u; i < count; i = i + 1u) {
        // Behind the lamp faces and the decals: three rows to the unit box, color and density, shape.
        let at = 27648u + i * 5u;
        let x = spark_records[at];
        let y = spark_records[at + 1u];
        let z = spark_records[at + 2u];
        let color = spark_records[at + 3u];
        let shape = spark_records[at + 4u];
        let o = vec3<f32>(dot(x, eye), dot(y, eye), dot(z, eye));
        let d = vec3<f32>(dot(x.xyz, ray), dot(y.xyz, ray), dot(z.xyz, ray));
        var t0 = 0.0;
        var t1 = 1.0;
        if (shape.x > 0.5) {
            let a = max(dot(d, d), 1e-12);
            let b = dot(o, d);
            let h = b * b - a * (dot(o, o) - 1.0);
            if (h <= 0.0) {
                continue;
            }
            t0 = max(t0, (-b - sqrt(h)) / a);
            t1 = min(t1, (-b + sqrt(h)) / a);
        } else {
            let inv = 1.0 / select(d, vec3<f32>(1e-9), abs(d) < vec3<f32>(1e-9));
            let p = (vec3<f32>(-1.0) - o) * inv;
            let q = (vec3<f32>(1.0) - o) * inv;
            let near = min(p, q);
            let far = max(p, q);
            t0 = max(t0, max(near.x, max(near.y, near.z)));
            t1 = min(t1, min(far.x, min(far.y, far.z)));
        }
        if (t1 <= t0) {
            continue;
        }
        var sum = 0.0;
        for (var k = 0u; k < 4u; k = k + 1u) {
            var gauss = SPARK_GAUSS_X;
            var weight = SPARK_GAUSS_W;
            let p = o + d * mix(t0, t1, gauss[k] * 0.5 + 0.5);
            let q = max(vec3<f32>(1.0) - p * p, vec3<f32>(0.0));
            let soft = select(q.x * q.y * q.z, max(1.0 - dot(p, p), 0.0), shape.x > 0.5);
            sum = sum + weight[k] * mix(1.0, soft, shape.y) * exp(-shape.z * (p.y + 1.0));
        }
        let hidden = 1.0 - exp(-color.a * sum * (t1 - t0) * len);
        out = mix(out, color.rgb, hidden);
    }
    return out;
}

// Equal intervals in atan((t - t0) / h) integrate equal amounts of inverse-square light.
// Concentrate the shadow taps around the lamp, not on metres of nearly unlit foreground.
const SPARK_FOG_SHADOW_TAPS: u32 = 8u;
fn spark_fog_visibility(li: Light, dir: vec3<f32>, t0: f32, h: f32, angles: vec2<f32>) -> vec3<f32> {
    var light = vec3<f32>(0.0);
    for (var k = 0u; k < SPARK_FOG_SHADOW_TAPS; k = k + 1u) {
        let u = (f32(k) + 0.5) / f32(SPARK_FOG_SHADOW_TAPS);
        let t = t0 + h * tan(mix(angles.x, angles.y, u));
        let p = frame.camera_pos.xyz + dir * t;
        var weight = 1.0;
        if (li.color.w > 0.5) {
            let d = p - li.position.xyz;
            let cosine = dot(d, li.direction.xyz) / max(length(d), 1e-5);
            weight = smoothstep(li.direction.w, max(li.params.x, li.direction.w + 1e-6), cosine);
        }
        if (weight <= 0.0) {
            continue;
        }
        let face = spark_lamp_face(spark_lamp_face_index(li, p));
        let clip = face.view_proj * vec4<f32>(p, 1.0);
        // The small gap inside the shadow camera's near plane is unoccluded.
        if (clip.z > 0.0 && clip.w > 1e-5) {
            let q = clip.xyz / clip.w;
            let edge = face.info.x * 0.5;
            let uv = clamp(q.xy * vec2<f32>(0.5, -0.5) + 0.5, vec2<f32>(edge), vec2<f32>(1.0 - edge));
            let at = face.tile.xy + uv * face.tile.z;
            weight *= textureSampleCompareLevel(spark_light_shadow_map, spark_shadow_sampler, at, i32(face.tile.w), q.z - 0.00015);
        }
        light += spark_lamp_picture(li, normalize(p - li.position.xyz)) * weight;
    }
    return light / f32(SPARK_FOG_SHADOW_TAPS);
}

// Closest a view ray may pass a lamp (m) in the scattering integral: nearer, the 1/h term of a point light blows up.
const SPARK_FOG_LIGHT_MIN_DISTANCE: f32 = 0.15;
// Isotropic phase function, 1 / (4 pi): the share of scattered light that goes towards the camera.
const SPARK_FOG_PHASE: f32 = 0.0795775;
// Lamps a pixel scatters at most (the closest ones; the buffer is sorted by distance): bounds the cost per pixel.
const SPARK_FOG_LIGHTS: u32 = 64u;

// Light of point and spot lamps scattered by the fog towards the camera along `ray` (camera -> end point): halos round
// street lamps, the cone of a searchlight in the mist. The inverse-square in-scattering of a point light along a
// straight ray has a closed form. Only lamps with an assigned shadow map take the additional visibility taps.
fn fog_lights(ray: vec3<f32>) -> vec3<f32> {
    let ray_length = length(ray);
    let count = min(frame.light_count.x, SPARK_FOG_LIGHTS);
    if (ray_length < 1e-3 || count == 0u || frame.fog.z < 0.5) {
        return vec3<f32>(0.0);
    }
    let origin = frame.camera_pos.xyz;
    let dir = ray / ray_length;
    // The fog's density per metre: the same near / far ramp that colours distant surfaces.
    let density = 1.0 / max(frame.fog.y - frame.fog.x, 1.0);
    var sum = vec3<f32>(0.0);
    for (var i = 0u; i < count; i = i + 1u) {
        let li = lights[i];
        let range = li.position.w;
        let t0 = dot(li.position.xyz - origin, dir);
        let miss = distance(li.position.xyz, origin + dir * t0);
        if (miss >= range) {
            continue;
        }
        let half_chord = sqrt(max(range * range - miss * miss, 0.0));
        let entry = max(t0 - half_chord, 0.0);
        let exit = min(t0 + half_chord, ray_length);
        if (entry >= exit) {
            continue;
        }
        let h = max(miss, SPARK_FOG_LIGHT_MIN_DISTANCE);
        let angles = atan((vec2<f32>(entry, exit) - t0) / h);
        let integral = (angles.y - angles.x) / h;
        let x = miss / range;
        let window = (1.0 - x * x) * (1.0 - x * x);
        var cone = vec3<f32>(1.0);
        if (frame.light_shadow.x > 0.5 && li.params.y > 0.5) {
            cone = spark_fog_visibility(li, dir, t0, h, angles);
        } else if (li.color.w > 0.5) {
            // The cone has to be tested on the lit side of the lamp. The point of the ray closest to the lamp is
            // perpendicular to the spot axis when the camera looks straight down the beam (a searchlight aimed away),
            // where the cone weight is zero. Test the closest point and both ends of the segment inside the lamp's
            // reach, and keep the best alignment: a ray down the beam is lit at its far end.
            let near = origin + dir * entry;
            let far = origin + dir * exit;
            let foot = origin + dir * clamp(t0, 0.0, ray_length);
            let axis = li.direction.xyz;
            let near_align = dot(normalize(near - li.position.xyz + vec3<f32>(1e-5)), axis);
            let far_align = dot(normalize(far - li.position.xyz + vec3<f32>(1e-5)), axis);
            let foot_align = dot(normalize(foot - li.position.xyz + vec3<f32>(1e-5)), axis);
            let best = max(far_align, max(near_align, foot_align));
            cone = vec3<f32>(smoothstep(li.direction.w, max(li.params.x, li.direction.w + 1e-6), best));
        }
        sum = sum + li.color.rgb * (integral * window * cone);
    }
    return sum * density * SPARK_FOG_PHASE;
}

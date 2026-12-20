// Screen-space ambient occlusion (hemisphere sampling in view space), at half resolution.
//
// Stage 1 (`ssao_ao`) runs at half the scene resolution: for every pixel the view-space position is
// rebuilt from the depth buffer the renderer already produces, a normal is derived from neighbouring
// depths, and `samples` points in the normal-oriented hemisphere of `radius` meters are tested
// against the same depth buffer. A per-pixel rotation breaks the sample pattern into noise.
//
// Stage 2 (`post`) upsamples the AO image with a depth-aware bilateral weight (a half-res
// AO sample only counts if it belongs to the same surface) and multiplies the image by it.
//
// AO still multiplies the lit image: the engine has no separate ambient/indirect target yet, so it
// also darkens direct light slightly. That is a known limit of the forward scene pass, not a stub.

struct Params {
    radius: f32,    // sampling radius in meters
    samples: u32,   // samples per pixel (1..64)
    strength: f32,  // 0 = off, 1 = full occlusion
    bias: f32,      // depth bias in meters against self-occlusion on flat surfaces
}

// A half-resolution pixel centre falls on a full-resolution texel boundary.
// Interpolated UVs can round either way on adjacent rows. Choose the texel
// once, then use its centre for both the depth lookup and the camera ray.
// The composite must use the same mapping, including odd-sized targets.
fn ao_depth_pixel(pixel: vec2<i32>, ao_size: vec2<i32>, size: vec2<i32>) -> vec2<i32> {
    let q = clamp(pixel, vec2<i32>(0), ao_size - vec2<i32>(1));
    // For ceil(size / 2), the nearest sample is 2q on odd axes and
    // 2q+1 on even axes. Avoid integer division in the 4x4 filter.
    let delta = size - 2 * ao_size;
    if (all(delta >= vec2<i32>(-1)) && all(delta <= vec2<i32>(0))) {
        return 2 * q + vec2<i32>(1) + delta;
    }
    // A previous post stage may have changed resolution.
    return ((2 * q + vec2<i32>(1)) * size) / (2 * ao_size);
}

fn depth_uv(pixel: vec2<i32>, size: vec2<i32>) -> vec2<f32> {
    return (vec2<f32>(pixel) + vec2<f32>(0.5)) / vec2<f32>(size);
}

fn view_pos_at(pixel: vec2<i32>, size: vec2<i32>) -> vec3<f32> {
    let q = clamp(pixel, vec2<i32>(0), size - vec2<i32>(1));
    let uv = depth_uv(q, size);
    let ndc = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, textureLoad(depth_texture, q, 0), 1.0);
    let w = frame.inv_view_proj * ndc;
    return (frame.view * vec4<f32>(w.xyz / w.w, 1.0)).xyz;
}

fn ssao_hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(12.9898, 78.233))) * 43758.5453);
}

@fragment
fn ssao_ao(p: PostInput) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(depth_texture));
    let q = ao_depth_pixel(vec2<i32>(p.position.xy), vec2<i32>(output_size()), size);
    if (textureLoad(depth_texture, q, 0) <= 0.0) {
        return vec4<f32>(1.0);
    }
    let pos = view_pos_at(q, size);
    let radius = max(params.radius, 0.0001);

    // Normal from the neighbour on the side with the smaller depth step (no halos at edges).
    let pr = view_pos_at(q + vec2<i32>(1, 0), size);
    let pl = view_pos_at(q - vec2<i32>(1, 0), size);
    let pd = view_pos_at(q + vec2<i32>(0, 1), size);
    let pu = view_pos_at(q - vec2<i32>(0, 1), size);
    let dx = select(pr - pos, pos - pl, abs(pl.z - pos.z) < abs(pr.z - pos.z));
    let dy = select(pd - pos, pos - pu, abs(pu.z - pos.z) < abs(pd.z - pos.z));
    // A depth step of zero (screen border, a degenerate pair) has no normal; treating it as
    // unoccluded is better than a normalized zero vector (NaN) that would spread through TAA.
    let c = cross(dx, dy);
    if (dot(c, c) < 1e-12) {
        return vec4<f32>(1.0, 1.0, 1.0, 1.0);
    }
    var n = normalize(c);
    if (dot(n, pos) > 0.0) {
        n = -n; // face the camera
    }

    // Per-pixel random rotation of the sample kernel around the normal.
    let angle = ssao_hash(p.position.xy) * 6.28318530718;
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(n.y) > 0.99);
    let t0 = normalize(cross(up, n));
    let b0 = cross(n, t0);
    let t = t0 * cos(angle) + b0 * sin(angle);
    let b = cross(n, t);

    // Depth precision falls with distance: a fixed bias in meters lets a far flat floor occlude itself in stripes.
    // Grow the bias with the view depth (0.5 % of it) so the reconstructed surface never shadows its own samples.
    let bias = params.bias + abs(pos.z) * 0.005;

    let count = clamp(params.samples, 1u, 64u);
    var occlusion = 0.0;
    for (var i = 0u; i < count; i = i + 1u) {
        // Fibonacci hemisphere direction; more samples close to the pixel.
        let fi = f32(i);
        let z = 1.0 - (fi + 0.5) / f32(count);
        let r = sqrt(max(0.0, 1.0 - z * z));
        let phi = fi * 2.39996323;
        let dir = t * (r * cos(phi)) + b * (r * sin(phi)) + n * z;
        let k = (fi + 1.0) / f32(count);
        let sample_pos = pos + dir * radius * mix(0.1, 1.0, k * k);

        let clip = frame.proj * vec4<f32>(sample_pos, 1.0);
        let suv = vec2<f32>(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
        if (any(suv < vec2<f32>(0.0)) || any(suv > vec2<f32>(1.0))) {
            continue;
        }
        let scene_z = -linear_depth(suv);
        // Ignore occluders far outside the radius (e.g. a wall far in front of the pixel).
        let dist = abs(pos.z - scene_z);
        let range = 1.0 - smoothstep(0.0, radius, dist);
        occlusion = occlusion + select(0.0, 1.0, scene_z >= sample_pos.z + bias) * range;
    }
    let ao_linear = clamp(1.0 - occlusion / f32(count) * params.strength, 0.0, 1.0);
    let ao = ao_linear * ao_linear;
    return vec4<f32>(ao, ao, ao, 1.0);
}

// Apply: input is the half-res AO image, texture1 is the full-res image so far. A 4x4 neighbourhood of half-res AO
// samples is averaged (this is the blur that turns the per-pixel kernel rotation into smooth occlusion), each weighted
// by how close its depth is to the full-res pixel's *relative* to that depth: on a far floor neighbouring rows are
// metres apart yet the same surface, and an absolute weight there picked one noisy row and drew stripes.
fn post(p: PostInput) -> vec4<f32> {
    let src = textureSampleLevel(texture1, linear_sampler, p.uv, 0.0);
    let dims = vec2<i32>(textureDimensions(input_texture));
    let size = vec2<i32>(textureDimensions(depth_texture));
    let uv = p.position.xy / output_size();
    let center_depth = max(linear_depth(uv), 0.0001);
    let base = vec2<i32>(floor(uv * vec2<f32>(dims) - vec2<f32>(0.5)));
    var ao = 0.0;
    var wsum = 0.0;
    for (var y = -1; y < 3; y = y + 1) {
        for (var x = -1; x < 3; x = x + 1) {
            let q = clamp(base + vec2<i32>(x, y), vec2<i32>(0), dims - vec2<i32>(1));
            let a = textureLoad(input_texture, q, 0).r;
            let d = linear_depth(depth_uv(ao_depth_pixel(q, dims, size), size));
            // A sample 3 % nearer or farther than the pixel weighs half: another surface, not this one.
            let w = 1.0 / (1.0 + abs(d - center_depth) / center_depth * 33.0);
            ao = ao + a * w;
            wsum = wsum + w;
        }
    }
    let applied = select(1.0, ao / max(wsum, 0.0001), wsum > 0.0);
    return vec4<f32>(src.rgb * applied, src.a);
}


struct Object {
    model: mat4x4<f32>,
    normal_matrix: mat4x4<f32>,
    color: vec4<f32>,  // material color, linear
    data: vec4<f32>,   // material.data: free for your shader
    info: vec4<f32>,   // tiling x, tiling y, unlit (0 / 1), pbr (0 / 1)
    pbr: vec4<f32>,    // metallic, roughness, has normal map (0 / 1), flags: 1 ORM, 2 emissive, 4 BC5, 8 RGB sheen, 16/32 sheen color/roughness maps, 64 transformed sheen UVs
    emissive: vec4<f32>, // rgb, linear; a = alpha below which pixels are cut out
    coat: vec4<f32>,     // clear coat amount (0 = none), clear coat roughness, sheen amount (0 = none), sheen roughness
    glass: vec4<f32>,    // transmission amount (0 = opaque), index of refraction, thickness (m), linear sheen red
    glass_tint: vec4<f32>, // Beer-Lambert absorption per metre (rgb), a = linear sheen green
    subsurface: vec4<f32>,      // subsurface amount (0 = none), mean free path in metres, thickness in metres, linear sheen blue
    subsurface_tint: vec4<f32>, // rgb of the light that scatters through, linear; a unused
    terrain: vec4<f32>,         // layer count (0 = not terrain), max height, has splat, has normal atlas
};

// One resident record per drawable object. `object` is the record used by this invocation.
@group(1) @binding(0) var<storage, read> spark_objects: array<Object>;
// CPU draw order or GPU-compacted slots per batch. Resolve the slot once per vertex and pass
// it flat to the fragment shader; the latter does not need a fourth storage binding.
@group(1) @binding(1) var<storage, read> spark_visible: array<u32>;
var<private> object: Object;
// Sun shadow map (see `sun_shadow`).
@group(0) @binding(1) var spark_shadow_map: texture_depth_2d_array;
// The comparison sampler and lamp shadow cubes live in sky.wgsl so the fog can test the same shadows.
// Visible point / spot lights of this frame: `lights` (group 0 binding 6) is declared in sky.wgsl, which the sky pass
// shares, so the fog's lamp halos reach the sky too.

// Clusters of the frame, built on the CPU each frame (crates/spark-render/src/clusters.rs): ONE array<u32>.
// Words 0..7 are the header: [0..2] grid x, y, z, [3] words per range, [4] word the ranges start at,
// [5] word the index page starts at, [6] lights laid out this frame, [7] reserved. After it one
// (offset, count) pair per cluster, then the index page: at `offset` there are `count` consecutive GLOBAL
// light indices (into `lights`). A cluster is (slice * grid_y + tile_y) * grid_x + tile_x. Reading these
// lists is what lets a fragment stop testing every light of the frame.
@group(0) @binding(10) var<storage, read> clusters: array<u32>;
@group(2) @binding(0) var base_texture: texture_2d<f32>;
@group(2) @binding(1) var base_sampler: sampler;
// Material normal map (a flat 1x1 map when the material has none). See `surface_normal`.
@group(2) @binding(2) var normal_texture: texture_2d<f32>;
// Material ORM map: R = ambient occlusion, G = roughness, B = metallic (white when the material has none).
@group(2) @binding(3) var orm_texture: texture_2d<f32>;
// Material emissive map (white when the material has none).
@group(2) @binding(4) var emissive_texture: texture_2d<f32>;
@group(3) @binding(0) var<uniform> params: Params;
@group(3) @binding(1) var texture1: texture_2d<f32>;
@group(3) @binding(2) var texture2: texture_2d<f32>;
@group(3) @binding(3) var linear_sampler: sampler;
@group(3) @binding(4) var nearest_sampler: sampler;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) color: vec4<f32>,        // linear, straight RGBA (white without COLOR_0)
};

// Vertex shader output = fragment shader input.
struct Fragment {
    @builtin(position) clip: vec4<f32>,   // vertex: clip position; fragment: pixel position
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,       // world space, not normalized
    @location(2) uv: vec2<f32>,           // already multiplied by the material tiling
    @location(3) custom: vec4<f32>,       // free for your shader (0 by default)
    @location(4) @interpolate(flat) spark_instance: u32,  // engine-managed, leave as is
    @location(5) tangent: vec4<f32>,
    @location(6) vertex_color: vec4<f32>, // interpolated COLOR_0
};

// KHR_texture_transform: scale, rotate about (0,0), then translate; the image origin is top left.
// Apply this affine mapping before interpolation, so each map gets its own gradients and mip selection.
fn spark_sheen_uv(uv: vec2<f32>, mapping: vec4<f32>, angle: f32) -> vec2<f32> {
    let dir = vec2<f32>(cos(angle), sin(angle));
    let scaled = uv * mapping.zw;
    return mapping.xy + dir * scaled.x + vec2<f32>(-dir.y, dir.x) * scaled.y;
}

fn default_vertex(v: VertexInput) -> Fragment {
    var f: Fragment;
    let world = object.model * vec4<f32>(v.position, 1.0);
    f.clip = frame.view_proj * world;
    f.world_pos = world.xyz;
    f.normal = (object.normal_matrix * vec4<f32>(v.normal, 0.0)).xyz;
    // Terrain stores the surface height in uv.y (metres) for the layer rules; scaling that by 1 / terrain size
    // turned every height into a few centimetres, so the height layers never fired.
    f.uv = select(v.uv * object.info.xy, v.uv, object.terrain.x > 0.5);
    f.custom = vec4<f32>(0.0);
    if ((u32(object.pbr.w + 0.5) & 64u) != 0u) {
        // Only the built-in shader sets this flag. See ObjectUniform::set_sheen_uv.
        let m = object.normal_matrix;
        let rough = vec4<f32>(m[0].w, m[1].w, m[2].w, object.terrain.y);
        f.custom = vec4<f32>(spark_sheen_uv(f.uv, m[3], object.terrain.z), spark_sheen_uv(f.uv, rough, object.terrain.w));
    }
    let parity = sign(dot(cross(object.model[0].xyz, object.model[1].xyz), object.model[2].xyz));
    f.tangent = vec4<f32>(
        (object.model * vec4<f32>(v.tangent.xyz * sign(object.info.x), 0.0)).xyz,
        v.tangent.w * parity * sign(object.info.x * object.info.y),
    );
    return f;
}

// Material color * texture.
fn surface_color(uv: vec2<f32>) -> vec4<f32> {
    return object.color * textureSample(base_texture, base_sampler, uv);
}

// How much sun reaches a point: 1 = lit, 0 = in shadow (contact-hardening PCSS, fades out at the shadow distance).
fn sun_shadow(world_pos: vec3<f32>, normal: vec3<f32>) -> f32 {
    if (frame.shadow.x < 0.5) {
        return 1.0;
    }
    let n = normalize(normal);
    var layer = 0u;
    if (frame.shadow_count.x > 1u) {
        let depth = -(frame.view * vec4<f32>(world_pos, 1.0)).z;
        for (var i = 0u; i + 1u < frame.shadow_count.x; i = i + 1u) {
            if (depth > frame.shadow_splits[i]) {
                layer = i + 1u;
            }
        }
    }
    let p = frame.shadow_cascades[layer] * vec4<f32>(world_pos + n * frame.shadow_offsets[layer], 1.0);
    let c = p.xyz / p.w;
    let uv = vec2<f32>(c.x * 0.5 + 0.5, 0.5 - c.y * 0.5);
    if (uv.x <= 0.0 || uv.y <= 0.0 || uv.x >= 1.0 || uv.y >= 1.0 || c.z >= 1.0) {
        return 1.0;
    }
    let fade = smoothstep(frame.shadow.w * 0.8, frame.shadow.w, distance(world_pos, frame.camera_pos.xyz));
    return mix(sun_shadow_pcss(uv, c.z, layer, world_pos), 1.0, fade);
}

// 16-point Poisson disk on the unit circle, for the blocker search and the filter.
const SPARK_POISSON = array<vec2<f32>, 16>(
    vec2<f32>(-0.94201624, -0.39906216), vec2<f32>(0.94558609, -0.76890725),
    vec2<f32>(-0.09418410, -0.92938870), vec2<f32>(0.34495938, 0.29387760),
    vec2<f32>(-0.91588581, 0.45771432), vec2<f32>(-0.81544232, -0.87912464),
    vec2<f32>(-0.38277543, 0.27676845), vec2<f32>(0.97484398, 0.75648379),
    vec2<f32>(0.44323325, -0.97511554), vec2<f32>(0.53742981, -0.47373420),
    vec2<f32>(-0.26496911, -0.41893023), vec2<f32>(0.79197514, 0.19090188),
    vec2<f32>(-0.24188840, 0.99706507), vec2<f32>(-0.81409955, 0.91437590),
    vec2<f32>(0.19984126, 0.78641367), vec2<f32>(0.14383161, -0.14100790),
);

// Per-point rotation of the disk, so 16 taps read as smooth noise (TAA resolves it) instead of 16 copies.
fn spark_disk_rotation(world_pos: vec3<f32>) -> mat2x2<f32> {
    let a = spark_hash_world(world_pos, 0u) * 6.2831853;
    let cs = cos(a);
    let sn = sin(a);
    return mat2x2<f32>(vec2<f32>(cs, sn), vec2<f32>(-sn, cs));
}

// Contact-hardening sun shadow (PCSS): the penumbra grows with the distance between the receiver and the average
// blocker in front of it, so a shadow is sharp where an object touches the ground and soft far from it.
fn sun_shadow_pcss(uv: vec2<f32>, depth: f32, layer: u32, world_pos: vec3<f32>) -> f32 {
    let texel = frame.shadow.y;
    let size = vec2<f32>(textureDimensions(spark_shadow_map).xy);
    let rot = spark_disk_rotation(world_pos);
    let bias = 0.0003;
    var blockers = 0.0;
    var blocker_depth = 0.0;
    for (var i = 0u; i < 16u; i = i + 1u) {
        let s = clamp(uv + rot * SPARK_POISSON[i] * (SPARK_PCSS_SEARCH * texel), vec2<f32>(0.0), vec2<f32>(1.0));
        let px = clamp(vec2<i32>(s * size), vec2<i32>(0), vec2<i32>(size) - vec2<i32>(1));
        let d = textureLoad(spark_shadow_map, px, i32(layer), 0);
        if (d < depth - bias) {
            blockers = blockers + 1.0;
            blocker_depth = blocker_depth + d;
        }
    }
    if (blockers < 0.5) {
        return 1.0;
    }
    let gap = depth - blocker_depth / blockers;
    let radius = clamp(gap * SPARK_PCSS_SCALE, 1.0, SPARK_PCSS_SEARCH) * texel;
    var sum = 0.0;
    for (var i = 0u; i < 16u; i = i + 1u) {
        let o = rot * SPARK_POISSON[i] * radius;
        sum = sum + textureSampleCompareLevel(spark_shadow_map, spark_shadow_sampler, uv + o, layer, depth - bias);
    }
    return sum / 16.0;
}

// Largest sun penumbra, in shadow-map texels, and how fast it grows with the receiver-to-blocker depth gap.
const SPARK_PCSS_SEARCH: f32 = 8.0;
const SPARK_PCSS_SCALE: f32 = 600.0;

// How much of light `i` (an index into `lights`) reaches a point: 1 = lit, 0 = in shadow.
// Lights without a shadow map (light.shadows = false, or beyond graphics.light_shadows) always return 1.
// Safe in non-uniform control flow (inside the light loop).
fn light_shadow(i: u32, world_pos: vec3<f32>, normal: vec3<f32>) -> f32 {
    let li = lights[i];
    if (frame.light_shadow.x < 0.5 || li.params.y < 0.5) {
        return 1.0;
    }
    // normal offset of ~1.5 texels at this distance (a 90 degree face spans 2 * distance)
    let texel = frame.light_shadow.y;
    let p = world_pos + normalize(normal) * (3.0 * texel * distance(world_pos, li.position.xyz));
    let layer = spark_lamp_layer(li, p);
    let c4 = frame.light_shadow_view_proj[layer] * vec4<f32>(p, 1.0);
    let c = c4.xyz / c4.w;
    let uv = vec2<f32>(c.x * 0.5 + 0.5, 0.5 - c.y * 0.5);
    var sum = 0.0;
    if (frame.light_shadow.z < 0.5) {
        // graphics.light_shadow_soft = false: 4 bilinear compares (2x2 texels each) ~1.5 texels apart
        for (var k = 0u; k < 4u; k = k + 1u) {
            let off = vec2<f32>(f32(k & 1u) - 0.5, f32(k >> 1u) - 0.5) * 1.5 * texel;
            let o = clamp(uv + off, vec2<f32>(texel * 0.5), vec2<f32>(1.0 - texel * 0.5));
            sum = sum + textureSampleCompareLevel(spark_light_shadow_map, spark_shadow_sampler, o, layer, c.z - 0.00015);
        }
        return sum / 4.0;
    }
    // Soft: 12 taps of the rotated Poisson disk, 2 texels across: round, noise-free under TAA, no 3x3 grid steps.
    let rot = spark_disk_rotation(world_pos);
    for (var k = 0u; k < 12u; k = k + 1u) {
        let o = clamp(uv + rot * SPARK_POISSON[k] * (2.0 * texel), vec2<f32>(texel * 0.5), vec2<f32>(1.0 - texel * 0.5));
        sum = sum + textureSampleCompareLevel(spark_light_shadow_map, spark_shadow_sampler, o, layer, c.z - 0.00015);
    }
    return sum / 12.0;
}

// ─── Clusters (layout at binding 10, builder in crates/spark-render/src/clusters.rs) ───

// Cluster a world point falls in: its screen tile from the projected position, its depth slice from the log
// of the view depth. Both mappings must match the CPU builder exactly (a light is only listed in the clusters
// it can touch), so a point behind the camera or outside the near / far range is clamped into an edge cluster
// rather than landing on a NaN tile or a slice that does not exist.
fn cluster_index(world_pos: vec3<f32>) -> u32 {
    let gx = max(clusters[0], 1u);
    let gy = max(clusters[1], 1u);
    let gz = max(clusters[2], 1u);
    let clip = frame.view_proj * vec4<f32>(world_pos, 1.0);
    // w <= 0 is behind the camera: dividing by a tiny w keeps the (clamped) tile finite instead of NaN
    let ndc = clip.xy / max(clip.w, 1e-9);
    let u = clamp(ndc.x * 0.5 + 0.5, 0.0, 0.9999999);
    let v = clamp(0.5 - ndc.y * 0.5, 0.0, 0.9999999);
    let lo = max(frame.camera.x, 0.001);
    let hi = max(frame.camera.y, lo * 2.0);
    let d = -(frame.view * vec4<f32>(world_pos, 1.0)).z;
    let t = clamp(log(max(d, lo) / lo) / log(hi / lo), 0.0, 0.9999999);
    let x = u32(u * f32(gx));
    let y = u32(v * f32(gy));
    let k = u32(t * f32(gz));
    return (k * gy + y) * gx + x;
}

// (offset, count) of the light list of the cluster of that point: `offset` is an absolute word index into
// `clusters`, `count` how many light indices follow it. A count of 0 means no local light reaches there.
fn cluster_light_range(world_pos: vec3<f32>) -> vec2<u32> {
    // Probe captures use a separate 1×1×1 grid; the zero-light path need not read either buffer.
    if (frame.light_count.x == 0u) {
        return vec2<u32>(0u);
    }
    let at = clusters[4] + cluster_index(world_pos) * clusters[3];
    return vec2<u32>(clusters[at], clusters[at + 1u]);
}

// Bound depth history reads in dense clusters and stop each ray at the lamp.
fn local_visibility(i: u32, p: vec3<f32>, n: vec3<f32>, l: vec3<f32>, dist: f32, rays: ptr<function, u32>) -> f32 {
    let visibility = light_shadow(i, p, n);
    let reach = min(frame.gi.w, dist);
    if (frame.gi.z <= 0.0 || reach <= 0.0 || dot(n, l) <= 0.0 || visibility <= 0.0 || *rays >= 2u) {
        return visibility;
    }
    *rays = *rays + 1u;
    return visibility * contact_shadow(p, n, l, reach, true);
}

// Light arriving at a point: ambient + sun (with shadows) + point / spot lights (linear rgb).
fn lighting(world_pos: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let n = normalize(normal);
    let sun = max(dot(n, normalize(-frame.sun_dir.xyz)), 0.0);
    var light = ambient_light(n);
    if (sun > 0.0) {
        light = light + frame.sun_color.rgb * sun * sun_shadow(world_pos, n);
    }
    // Only the lights listed in this point's cluster: clusters.rs already culled every other one out of it.
    let cluster = cluster_light_range(world_pos);
    var contact_rays = 0u;
    for (var k = 0u; k < cluster.y; k = k + 1u) {
        let i = clusters[cluster.x + k];
        let li = lights[i];
        let to_light = li.position.xyz - world_pos;
        let dist = length(to_light);
        let range = li.position.w;
        if (dist >= range) {
            continue;
        }
        let ldir = to_light / max(dist, 0.0001);
        let x = dist / range;
        let window = clamp(1.0 - x * x, 0.0, 1.0);
        var att = window * window / (1.0 + 4.0 * x * x);
        if (li.color.w > 0.5) {
            att = att * smoothstep(li.direction.w, li.params.x, dot(-ldir, li.direction.xyz));
        }
        let lambert = clamp((dot(n, ldir) + 0.15) / 1.15, 0.0, 1.0);
        // the cube lookup (9 taps) is the most expensive part of a light: only where it can change the result
        if (att * lambert <= 0.0) {
            continue;
        }
        let visibility = local_visibility(i, world_pos, n, ldir, dist, &contact_rays);
        light = light + li.color.rgb * att * lambert * visibility;
    }
    return light;
}

// ─── Normal maps ───────────────────────────────────────────────

// Tangent-space normal of the material's normal map, in -1..1. A two-channel map (BC5, bit 4 of
// object.pbr.w) holds only x and y: z is rebuilt from them, because such a texture has no blue channel
// to read (it samples as 0, which would bend every normal towards -Z).
fn sample_normal_map(uv: vec2<f32>) -> vec3<f32> {
    let encoded = textureSample(normal_texture, base_sampler, uv).rgb * 2.0 - 1.0;
    if ((u32(object.pbr.w + 0.5) & 4u) == 0u) {
        return encoded;
    }
    let xy = encoded.xy;
    let rebuilt = vec3<f32>(xy, sqrt(max(1.0 - dot(xy, xy), 0.0)));
    return rebuilt * inverseSqrt(max(dot(rebuilt, rebuilt), 1e-30));
}

// Shading normal: the geometric normal tilted by the material's tangent-space normal map
// (OpenGL convention, green = +V). Tangents come from screen-space derivatives (no tangent
// attribute needed); materials without a normal map sample a flat 1x1 map, so the result is the
// geometric normal. Call it in uniform control flow (it uses derivatives).
fn surface_normal(world_pos: vec3<f32>, normal: vec3<f32>, uv: vec2<f32>) -> vec3<f32> {
    let n = normalize(normal);
    let tn = sample_normal_map(uv);
    let dp1 = dpdx(world_pos);
    let dp2 = dpdy(world_pos);
    let duv1 = dpdx(uv);
    let duv2 = dpdy(uv);
    let dp2perp = cross(dp2, n);
    let dp1perp = cross(n, dp1);
    let t = dp2perp * duv1.x + dp1perp * duv2.x;
    let b = dp2perp * duv1.y + dp1perp * duv2.y;
    let scale = max(dot(t, t), dot(b, b));
    let inv = inverseSqrt(max(scale, 1e-30));
    let mapped = normalize(t * inv * tn.x + b * inv * tn.y + n * tn.z);
    // No normal map, or degenerate UVs (no tangent frame): keep the geometric normal.
    return select(mapped, n, object.pbr.z < 0.5 || scale < 1e-20);
}

// ─── PBR (metallic / roughness, Cook-Torrance GGX) ─────────────

const PI: f32 = 3.14159265359;

// GGX / Trowbridge-Reitz normal distribution. `alpha` = perceptual roughness squared.
fn distribution_ggx(n_dot_h: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / max(PI * d * d, 1e-7);
}

// Height-correlated Smith visibility (Heitz 2014): G / (4 NdotV NdotL) in one term.
fn visibility_smith(n_dot_v: f32, n_dot_l: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let gv = n_dot_l * sqrt(max(n_dot_v * n_dot_v * (1.0 - a2) + a2, 0.0));
    let gl = n_dot_v * sqrt(max(n_dot_l * n_dot_l * (1.0 - a2) + a2, 0.0));
    return 0.5 / max(gv + gl, 1e-7);
}

// Schlick Fresnel.
fn fresnel_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
}

// Reflected light for one light direction `l` with irradiance `radiance` (light color * attenuation).
// Light colors use the same convention as the classic shader: a white light at normal incidence
// lights a white diffuse surface to its full color (the BRDF is scaled by PI).
fn pbr_direct(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, radiance: vec3<f32>, base: vec3<f32>, metallic: f32, roughness: f32) -> vec3<f32> {
    let n_dot_l = max(dot(n, l), 0.0);
    let n_dot_v = max(dot(n, v), 1e-4);
    let sss = clamp(object.subsurface.x, 0.0, 1.0);
    let f0 = mix(vec3<f32>(0.04), base, metallic);
    // Diffuse loses the light reflected at the view angle (Fresnel transmittance), not the
    // direction-dependent highlight's Fresnel: keeping the two fractions complementary here is
    // what keeps the whole lobe at or below unit reflectance at grazing angles.
    let diffuse = (vec3<f32>(1.0) - fresnel_schlick(n_dot_v, f0)) * (1.0 - metallic) * base;
    // Subsurface scattering wraps the diffuse lobe past the terminator (half Lambert at full amount) and tints it
    // with the colour of the light that travels inside the material. Without it the lobe is plain Lambert.
    let wrap = clamp((dot(n, l) + SPARK_SUBSURFACE_WRAP) / (1.0 + SPARK_SUBSURFACE_WRAP), 0.0, 1.0);
    let diffuse_rgb = mix(diffuse, diffuse * object.subsurface_tint.rgb, sss);
    var rgb = diffuse_rgb * radiance * mix(n_dot_l, wrap, sss);
    if (n_dot_l <= 0.0) {
        return rgb;
    }
    let h = normalize(v + l);
    let n_dot_h = max(dot(n, h), 0.0);
    let v_dot_h = clamp(dot(v, h), 0.0, 1.0);
    let alpha = max(roughness * roughness, 1e-4);
    let f = fresnel_schlick(v_dot_h, f0);
    let specular = distribution_ggx(n_dot_h, alpha) * visibility_smith(n_dot_v, n_dot_l, alpha) * f;
    rgb = rgb + specular * PI * radiance * n_dot_l;
    return rgb;
}

// How far the diffuse lobe wraps past the terminator at full subsurface amount: 0 = plain Lambert, 1 = half lambert.
const SPARK_SUBSURFACE_WRAP: f32 = 0.5;
// Floor on the exit cosine of the transmission path, so a grazing back-light never divides by zero.
const SPARK_SUBSURFACE_MIN_EXIT: f32 = 0.05;

// Light that entered the far side of a thin material and left towards the camera (a leaf, wax, a thin ear). The path
// inside is the thickness over the exit cosine, and Beer-Lambert `exp(-path / radius)` is the share that survives;
// the amount, the scatter colour and the base colour say how much of it shows.
fn subsurface_transmission(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, radiance: vec3<f32>, base: vec3<f32>) -> vec3<f32> {
    let amount = clamp(object.subsurface.x, 0.0, 1.0);
    let back = dot(-n, l);
    if (amount <= 0.0 || back <= 0.0) {
        return vec3<f32>(0.0);
    }
    let exit = max(dot(v, -l), SPARK_SUBSURFACE_MIN_EXIT);
    let path = max(object.subsurface.z, 0.0) / exit;
    let transmit = exp(-path / max(object.subsurface.y, 1e-3));
    return base * object.subsurface_tint.rgb * radiance * (amount * back * transmit);
}

// Ambient light on a PBR surface: the split-sum of the prefiltered sky (diffuse irradiance and
// GGX-prefiltered specular from `ibl.rs`), or the flat ambient color when the sky does not light
// the scene. Keeps metals from going black without direct lights.
fn pbr_ambient(world_pos: vec3<f32>, n: vec3<f32>, v: vec3<f32>, base: vec3<f32>, metallic: f32, roughness: f32) -> vec3<f32> {
    let n_dot_v = max(dot(n, v), 1e-4);
    let f0 = mix(vec3<f32>(0.04), base, metallic);
    let r = reflect(-v, n);
    if (frame.sky.z > 0.0 && frame.ibl.x > 0.0) {
        let ab = ibl_brdf(n_dot_v, roughness);
        // Multiple scattering (Fdez-Aguera 2019): single-scatter GGX loses up to a third of the energy of a rough
        // metal; adding it back keeps rough gold gold instead of grey.
        let energy = vec3<f32>(1.0) + f0 * (1.0 / max(ab.x + ab.y, 1e-3) - 1.0);
        let specular = (f0 * ab.x + vec3<f32>(ab.y)) * energy;
        let diffuse = ibl_diffuse(n) * (vec3<f32>(1.0) - specular) * (1.0 - metallic) * base * frame.sky.z;
        return diffuse + probe_specular(world_pos, r, roughness) * specular;
    }
    // No sky lighting (or no prefiltered maps): a flat split by the normal-incidence Fresnel.
    let specular = f0;
    let diffuse = ambient_light(n) * (vec3<f32>(1.0) - specular) * (1.0 - metallic) * base;
    return diffuse + probe_specular(world_pos, r, roughness) * specular;
}

// Full PBR lighting of a surface point: ambient + sun (with shadows) + point / spot lights.
fn pbr_lighting(world_pos: vec3<f32>, normal: vec3<f32>, base: vec3<f32>, metallic: f32, roughness: f32) -> vec3<f32> {
    // Game shaders own texture1 and texture2; their public lighting helper takes factors only.
    return spark_pbr_lighting(world_pos, normal, base, metallic, roughness, vec4<f32>(1.0));
}

// Only the built-in shader sets these bits. Gradients are taken in uniform control flow,
// but the fetches are strictly opt-in and performed once per fragment, not once per light.
// GPU sRGB conversion leaves alpha linear, even when both slots refer to the same image.
fn spark_sheen_maps(f: Fragment) -> vec4<f32> {
    let flags = u32(object.pbr.w + 0.5);
    let uv = select(f.uv.xyxy, f.custom, (flags & 64u) != 0u);
    let dx = dpdx(uv);
    let dy = dpdy(uv);
    var tint = vec3<f32>(1.0);
    var roughness = 1.0;
    if ((flags & 16u) != 0u) {
        tint = textureSampleGrad(texture1, base_sampler, uv.xy, dx.xy, dy.xy).rgb;
    }
    if ((flags & 32u) != 0u) {
        roughness = textureSampleGrad(texture2, base_sampler, uv.zw, dx.zw, dy.zw).a;
    }
    return vec4<f32>(tint, roughness);
}

struct SparkFabric {
    color: vec3<f32>,
    roughness: f32,
    // Directional albedo and 1/(1+Lambda) at NdotV. A negative mask selects legacy fabric.
    view: vec2<f32>,
};

fn spark_fabric(n: vec3<f32>, v: vec3<f32>, base: vec3<f32>, maps: vec4<f32>) -> SparkFabric {
    let roughness = clamp(object.coat.w * maps.a, 0.0, 1.0);
    if ((u32(object.pbr.w + 0.5) & 8u) == 0u || object.coat.z <= 0.0) {
        return SparkFabric(base * maps.rgb, roughness, vec2<f32>(0.0, -1.0));
    }
    let factor = vec3<f32>(object.glass.w, object.glass_tint.w, object.subsurface.w);
    let uv = vec2<f32>(clamp(dot(n, v), 0.0, 1.0), roughness);
    let view = textureSampleLevel(spark_ibl_brdf, spark_sky_sampler, uv, 0.0).ba;
    return SparkFabric(factor * maps.rgb, roughness, view);
}

// KHR_materials_sheen: attenuate the underlying BRDF, not the clear coat above it.
fn spark_fabric_scale(fabric: SparkFabric, albedo: f32) -> f32 {
    let weight = max(max(fabric.color.r, fabric.color.g), fabric.color.b) * object.coat.z;
    return clamp(1.0 - weight * albedo, 0.0, 1.0);
}

fn spark_pbr_lighting(world_pos: vec3<f32>, normal: vec3<f32>, base: vec3<f32>, metallic: f32, roughness: f32, maps: vec4<f32>) -> vec3<f32> {
    let n = normalize(normal);
    let v = normalize(frame.camera_pos.xyz - world_pos);
    let r = clamp(roughness, 0.045, 1.0); // a perfect mirror has no highlight for point lights
    let m = clamp(metallic, 0.0, 1.0);
    var rgb = pbr_ambient(world_pos, n, v, base, m, r);
    // Diffuse GI from the irradiance probe grid (`graphics.gi_probes`): light bounced by nearby geometry, including
    // geometry off screen. It is added to the sky's indirect light; SSGI below still adds screen-space detail.
    let probe = probe_irradiance(world_pos, n);
    if (probe.a > 0.0) {
        let f0 = mix(vec3<f32>(0.04), base, m);
        rgb = rgb + probe.rgb * (vec3<f32>(1.0) - f0) * (1.0 - m) * base * probe.a;
    }
    // Screen-space GI: where bounce rays hit nearby surfaces, their light replaces that share of the sky's diffuse light.
    let gi = ssgi_gather(world_pos, n);
    if (gi.a > 0.0) {
        let f0 = mix(vec3<f32>(0.04), base, m);
        let sky_diffuse = select(ambient_light(n), ibl_diffuse(n) * frame.sky.z, frame.sky.z > 0.0 && frame.ibl.x > 0.0);
        rgb = rgb + (gi.rgb - sky_diffuse) * (vec3<f32>(1.0) - f0) * (1.0 - m) * base * gi.a;
    }
    // Screen-space reflection: what is on screen replaces the sky in the reflected light, where the trace hits.
    let ssr = ssr_trace(world_pos, n, reflect(-v, n), r);
    if (ssr.a > 0.0) {
        let n_dot_v = max(dot(n, v), 1e-4);
        let f0 = mix(vec3<f32>(0.04), base, m);
        let ab = ibl_brdf(n_dot_v, r);
        let env = (f0 * ab.x + vec3<f32>(ab.y)) * (vec3<f32>(1.0) + f0 * (1.0 / max(ab.x + ab.y, 1e-3) - 1.0));
        let sky = probe_specular(world_pos, reflect(-v, n), r);
        rgb = rgb + (ssr.rgb - sky) * env * ssr.a;
    }
    let fabric = spark_fabric(n, v, base, maps);
    if (fabric.view.y >= 0.0) {
        rgb = rgb * spark_fabric_scale(fabric, fabric.view.x);
    }
    var coat_direct = vec3<f32>(0.0);
    let sun_l = normalize(-frame.sun_dir.xyz);
    // A scattering surface also needs the light coming from behind it, so past the terminator it still pays for the
    // shadow lookup; every other back-facing surface skips it.
    if (dot(n, sun_l) > 0.0 || object.subsurface.x > 0.0) {
        let radiance = frame.sun_color.rgb * sun_shadow(world_pos, n) * contact_shadow(world_pos, n, sun_l, frame.gi.w, false);
        let sheen = sheen_direct(n, v, sun_l, radiance, fabric);
        rgb = rgb + pbr_direct(n, v, sun_l, radiance, base, m, r) * sheen.a;
        rgb = rgb + subsurface_transmission(n, v, sun_l, radiance, base);
        if (dot(n, sun_l) > 0.0) {
            // Sheen sits under the clear coat and must still contribute on uncoated fabric.
            rgb = rgb + sheen.rgb;
            coat_direct = clearcoat_direct(n, v, sun_l, radiance);
        }
    }
    // Only the lights listed in this point's cluster: clusters.rs already culled every other one out of it.
    let cluster = cluster_light_range(world_pos);
    var contact_rays = 0u;
    for (var k = 0u; k < cluster.y; k = k + 1u) {
        let i = clusters[cluster.x + k];
        let li = lights[i];
        let to_light = li.position.xyz - world_pos;
        let dist = length(to_light);
        let range = li.position.w;
        if (dist >= range) {
            continue;
        }
        let ldir = to_light / max(dist, 0.0001);
        let x = dist / range;
        let window = clamp(1.0 - x * x, 0.0, 1.0);
        var att = window * window / (1.0 + 4.0 * x * x);
        if (li.color.w > 0.5) {
            att = att * smoothstep(li.direction.w, li.params.x, dot(-ldir, li.direction.xyz));
        }
        let lit = dot(n, ldir) > 0.0;
        // A scattering surface keeps a light behind it for the transmission term; nothing else needs it.
        if (att <= 0.0 || (!lit && object.subsurface.x <= 0.0)) {
            continue;
        }
        let visibility = local_visibility(i, world_pos, n, ldir, dist, &contact_rays);
        let radiance = li.color.rgb * att * visibility;
        let sheen = sheen_direct(n, v, ldir, radiance, fabric);
        rgb = rgb + pbr_direct(n, v, ldir, radiance, base, m, r) * sheen.a;
        rgb = rgb + subsurface_transmission(n, v, ldir, radiance, base);
        if (lit) {
            rgb = rgb + sheen.rgb;
            coat_direct = coat_direct + clearcoat_direct(n, v, ldir, radiance);
        }
    }
    return clearcoat_layer(rgb + sheen_ambient(n, v, fabric), coat_direct, world_pos, n, v);
}

// Charlie distribution (Estevez & Kulla 2017). RGB is the reflected light;
// alpha is the fraction of the underlying material left after albedo scaling.
fn sheen_direct(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, radiance: vec3<f32>, fabric: SparkFabric) -> vec4<f32> {
    let amount = object.coat.z;
    let n_dot_l = max(dot(n, l), 0.0);
    if (amount <= 0.0 || n_dot_l <= 0.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let alpha = max(fabric.roughness * fabric.roughness, 0.01);
    let n_dot_v = max(dot(n, v), 1e-4);
    let h = normalize(v + l);
    let sin2 = max(1.0 - pow(max(dot(n, h), 0.0), 2.0), 0.0);
    let inv = 1.0 / alpha;
    let d = (2.0 + inv) * pow(sin2, inv * 0.5) / (2.0 * PI);
    // Keep the original base-tinted scalar response for existing authored materials.
    var vis = 1.0 / (4.0 * (n_dot_l + n_dot_v - n_dot_l * n_dot_v));
    var scale = 1.0;
    if (fabric.view.y >= 0.0) {
        let uv = vec2<f32>(min(n_dot_l, 1.0), fabric.roughness);
        let light = textureSampleLevel(spark_ibl_brdf, spark_sky_sampler, uv, 0.0).ba;
        // For a=1/(1+LambdaV), b=1/(1+LambdaL), G=ab/(a+b-ab).
        let ab = fabric.view.y * light.y;
        let g = ab / max(fabric.view.y + light.y - ab, 1e-6);
        let edge = 0.5 / f32(textureDimensions(spark_ibl_brdf).x);
        vis = g / (4.0 * max(n_dot_l, edge) * max(n_dot_v, edge));
        scale = spark_fabric_scale(fabric, max(fabric.view.x, light.x));
    }
    return vec4<f32>(fabric.color * amount * d * vis * PI * radiance * n_dot_l, scale);
}

fn sheen_ambient(n: vec3<f32>, v: vec3<f32>, fabric: SparkFabric) -> vec3<f32> {
    let amount = object.coat.z;
    if (amount <= 0.0) {
        return vec3<f32>(0.0);
    }
    let sky = select(ambient_light(n), ibl_diffuse(n) * frame.sky.z, frame.sky.z > 0.0 && frame.ibl.x > 0.0);
    if (fabric.view.y >= 0.0) {
        return sky * fabric.color * amount * fabric.view.x;
    }
    let rim = pow(1.0 - max(dot(n, v), 0.0), 3.0);
    return sky * fabric.color * amount * rim * mix(0.4, 0.8, fabric.roughness);
}

// Specular highlight of the clear coat layer (an IOR 1.5 dielectric, f0 = 0.04) for one light.
fn clearcoat_direct(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, radiance: vec3<f32>) -> vec3<f32> {
    let amount = object.coat.x;
    let n_dot_l = max(dot(n, l), 0.0);
    if (amount <= 0.0 || n_dot_l <= 0.0) {
        return vec3<f32>(0.0);
    }
    let rough = clamp(object.coat.y, 0.045, 1.0);
    let alpha = max(rough * rough, 1e-4);
    let h = normalize(v + l);
    let f = fresnel_schlick(clamp(dot(v, h), 0.0, 1.0), vec3<f32>(0.04));
    let spec = distribution_ggx(max(dot(n, h), 0.0), alpha) * visibility_smith(max(dot(n, v), 1e-4), n_dot_l, alpha) * f;
    return spec * PI * radiance * n_dot_l * amount;
}

// Puts the clear coat over a lit surface: the base is dimmed by the light the coat reflects at this view angle,
// then the coat's own reflection of the environment (screen-space where it hits) and its highlights are added.
fn clearcoat_layer(base_rgb: vec3<f32>, coat_direct: vec3<f32>, world_pos: vec3<f32>, n: vec3<f32>, v: vec3<f32>) -> vec3<f32> {
    let amount = object.coat.x;
    if (amount <= 0.0) {
        return base_rgb;
    }
    let rough = clamp(object.coat.y, 0.045, 1.0);
    let n_dot_v = max(dot(n, v), 1e-4);
    let fc = fresnel_schlick(n_dot_v, vec3<f32>(0.04)).x * amount;
    let r = reflect(-v, n);
    let ab = ibl_brdf(n_dot_v, rough);
    var env = probe_specular(world_pos, r, rough);
    let ssr = ssr_trace(world_pos, n, r, rough);
    env = mix(env, ssr.rgb, ssr.a);
    let coat_env = env * (0.04 * ab.x + ab.y) * amount;
    return base_rgb * (1.0 - fc) + coat_env + coat_direct;
}

// Height fog: the average fog density along the view ray when the density falls off exponentially above
// `frame.fog_height.y` (1 at or below it). Integrated exactly, so a ray that climbs a hill thins out smoothly.
fn height_fog(world_pos: vec3<f32>) -> f32 {
    let falloff = frame.fog_height.x;
    if (falloff <= 0.0) {
        return 1.0;
    }
    let y0 = max(frame.camera_pos.y - frame.fog_height.y, 0.0);
    let y1 = max(world_pos.y - frame.fog_height.y, 0.0);
    let dy = y1 - y0;
    if (abs(dy) < 1e-3) {
        return exp(-falloff * y0);
    }
    return clamp((exp(-falloff * y0) - exp(-falloff * y1)) / (falloff * dy), 0.0, 1.0);
}

fn apply_fog(rgb: vec3<f32>, world_pos: vec3<f32>) -> vec3<f32> {
    if (frame.fog.z < 0.5) {
        return rgb;
    }
    let d = distance(world_pos, frame.camera_pos.xyz);
    let amount = clamp((d - frame.fog.x) / max(frame.fog.y - frame.fog.x, 0.001), 0.0, 1.0) * height_fog(world_pos);
    var fogged = mix(rgb, frame.fog_color.rgb, amount);
    if (frame.fog.w > 0.0 && frame.shadow.x > 0.5) {
        fogged = fogged + volumetric_sun(world_pos) * frame.fog.w;
    }
    if (frame.fog.w > 0.0) {
        fogged = fogged + fog_lights(world_pos - frame.camera_pos.xyz) * frame.fog.w;
    }
    return fogged;
}

// One shadow-map tap of the sun at a point in the air (no normal, no filter): the cheap test the volumetric march
// repeats along a view ray.
fn sun_visible_at(p: vec3<f32>) -> f32 {
    var layer = 0u;
    if (frame.shadow_count.x > 1u) {
        let depth = -(frame.view * vec4<f32>(p, 1.0)).z;
        for (var i = 0u; i + 1u < frame.shadow_count.x; i = i + 1u) {
            if (depth > frame.shadow_splits[i]) {
                layer = i + 1u;
            }
        }
    }
    let c4 = frame.shadow_cascades[layer] * vec4<f32>(p, 1.0);
    let c = c4.xyz / c4.w;
    let uv = vec2<f32>(c.x * 0.5 + 0.5, 0.5 - c.y * 0.5);
    if (uv.x <= 0.0 || uv.y <= 0.0 || uv.x >= 1.0 || uv.y >= 1.0 || c.z >= 1.0) {
        return 1.0;
    }
    return textureSampleCompareLevel(spark_shadow_map, spark_shadow_sampler, uv, layer, c.z - 0.0003);
}

// Steps of the volumetric march: with the per-pixel jitter TAA turns them into smooth shafts.
const SPARK_VOLUME_STEPS: u32 = 16u;
// Forward scattering of the haze (Henyey-Greenstein g): shafts glow when looking towards the sun.
const SPARK_VOLUME_G: f32 = 0.55;

// Sun light the fog scatters towards the camera between the eye and `world_pos`: a march through the sun shadow map,
// so the air in a shadow stays dark and the lit air between shadows forms shafts. Grows with the fog density
// (the same near / far ramp as the fog) and with the haze phase towards the sun.
fn volumetric_sun(world_pos: vec3<f32>) -> vec3<f32> {
    let to_point = world_pos - frame.camera_pos.xyz;
    let full = length(to_point);
    if (full < 1e-3) {
        return vec3<f32>(0.0);
    }
    let dir = to_point / full;
    let len = min(full, frame.shadow.w);
    let jitter = spark_hash_world(world_pos, 0x85ebca6bu);
    var lit = 0.0;
    for (var i = 0u; i < SPARK_VOLUME_STEPS; i = i + 1u) {
        let t = (f32(i) + jitter) / f32(SPARK_VOLUME_STEPS);
        lit = lit + sun_visible_at(frame.camera_pos.xyz + dir * (len * t));
    }
    lit = lit / f32(SPARK_VOLUME_STEPS);
    let cos_theta = dot(dir, normalize(-frame.sun_dir.xyz));
    let g2 = SPARK_VOLUME_G * SPARK_VOLUME_G;
    // Henyey-Greenstein, scaled so isotropic scattering is 1: `volumetric_light` then reads as a plain strength.
    let phase = (1.0 - g2) / pow(max(1.0 + g2 - 2.0 * SPARK_VOLUME_G * cos_theta, 1e-4), 1.5);
    // The share of the ray that is inside the fog: the same near / far ramp the fog colour uses.
    let density = clamp((len - frame.fog.x) / max(frame.fog.y - frame.fog.x, 0.001), 0.0, 1.0);
    return frame.sun_color.rgb * lit * phase * density;
}

// ─── Projected decals (see crates/spark-render/src/decals.rs) ───

struct Decal {
    box_from_world: mat4x4<f32>,
    color: vec4<f32>,  // linear rgb, a = coverage
    normal: vec4<f32>, // xyz = facing direction, w = image layer (-1 = none)
};
@group(0) @binding(13) var<uniform> spark_decals: array<Decal, 128>;
@group(0) @binding(14) var spark_decal_images: texture_2d_array<f32>;

// Below this facing (cosine between the surface normal and the decal's), a surface gets no decal: it would smear.
const SPARK_DECAL_MIN_FACING: f32 = 0.2;
// Share of the box depth over which a decal fades at its front and back faces.
const SPARK_DECAL_DEPTH_FADE: f32 = 0.2;

// The base color with every decal whose box holds this point blended over it, oldest first.
fn apply_decals(world_pos: vec3<f32>, n: vec3<f32>, base: vec3<f32>) -> vec3<f32> {
    var rgb = base;
    let count = min(frame.light_count.y, 128u);
    for (var i = 0u; i < count; i = i + 1u) {
        let d = spark_decals[i];
        let p = (d.box_from_world * vec4<f32>(world_pos, 1.0)).xyz;
        if (any(abs(p) > vec3<f32>(0.5))) {
            continue;
        }
        let facing = dot(n, d.normal.xyz);
        if (facing <= SPARK_DECAL_MIN_FACING) {
            continue;
        }
        var color = d.color;
        if (d.normal.w >= 0.0) {
            let uv = vec2<f32>(p.x + 0.5, 0.5 - p.y);
            color = color * textureSampleLevel(spark_decal_images, spark_sky_sampler, uv, i32(d.normal.w + 0.5), 0.0);
        }
        let depth_fade = 1.0 - smoothstep(0.5 - SPARK_DECAL_DEPTH_FADE * 0.5, 0.5, abs(p.z));
        let facing_fade = smoothstep(SPARK_DECAL_MIN_FACING, SPARK_DECAL_MIN_FACING + 0.3, facing);
        rgb = mix(rgb, color.rgb, clamp(color.a * depth_fade * facing_fade, 0.0, 1.0));
    }
    return rgb;
}

// The linear value whose sRGB encoding is `v`: a data value shown on an sRGB target reads back unchanged.
fn spark_debug_data(v: vec3<f32>) -> vec3<f32> {
    let c = clamp(v, vec3<f32>(0.0), vec3<f32>(1.0));
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

// A cluster lists candidates, not the lights that reach this fragment. Match the range and
// outer spot cone of both lighting paths before normals, material response or shadow taps.
// The six bands use RGB endpoints so their display values need no sRGB conversion.
fn spark_light_complexity(world_pos: vec3<f32>) -> vec3<f32> {
    let cluster = cluster_light_range(world_pos);
    var count = 0u;
    for (var k = 0u; k < cluster.y; k = k + 1u) {
        let li = lights[clusters[cluster.x + k]];
        let delta = world_pos - li.position.xyz;
        let dist = length(delta);
        if (dist >= li.position.w || !any(li.color.rgb > vec3<f32>(0.0))) {
            continue;
        }
        // Inside iff dot(delta / max(dist, 0.0001), direction) exceeds the outer cosine.
        if (li.color.w > 0.5 && dot(delta, li.direction.xyz) <= li.direction.w * max(dist, 0.0001)) {
            continue;
        }
        count = count + 1u;
        if (count >= 16u) { return vec3<f32>(1.0, 0.0, 0.0); }
    }
    if (count >= 8u) { return vec3<f32>(1.0, 1.0, 0.0); }
    if (count >= 4u) { return vec3<f32>(0.0, 1.0, 0.0); }
    if (count >= 2u) { return vec3<f32>(0.0, 1.0, 1.0); }
    if (count == 1u) { return vec3<f32>(0.0, 0.0, 1.0); }
    return vec3<f32>(0.0);
}

// `graphics.debug_view` (DebugView in spark-core render.rs): one input of the lighting instead of the lit color.
// Data views write the value so that the sRGB screen shows it as is (roughness 0.2 reads 51/255); post effects are off
// while a debug view is on (see post.rs).
fn debug_view(view: u32, world_pos: vec3<f32>, n: vec3<f32>, base: vec3<f32>, metal: f32, rough: f32) -> vec3<f32> {
    switch view {
        case 1u: { return base; }
        case 2u: { return spark_debug_data(n * 0.5 + vec3<f32>(0.5)); }
        case 3u: { return spark_debug_data(vec3<f32>(rough)); }
        case 4u: { return spark_debug_data(vec3<f32>(metal)); }
        // Lighting (5) uses the normal lighting path in default_fragment with a white material.
        case 6u: {
            let v = normalize(frame.camera_pos.xyz - world_pos);
            return vec3<f32>(ssr_trace(world_pos, n, reflect(-v, n), rough).a);
        }
        case 7u, 11u: {
            // Share the eight taps per volume. A dark room can have full effective coverage.
            let probe = probe_irradiance(world_pos, n);
            let coverage = vec3<f32>(1.0 - probe.a, probe.a, 0.0);
            return spark_debug_data(select(probe.rgb, coverage, view == 11u));
        }
        case 8u: { return spark_light_complexity(world_pos); }
        default: { return base; }
    }
}

// ─── Transmission / refraction (see crates/spark-render/src/transmission.rs) ───

// The refracted sample is clamped to this share of the screen around the pixel: a thick volume must not look up the
// far side of the level (or behind the camera) and paint the wrong object into the pane.
const SPARK_REFRACTION_MAX_UV: f32 = 0.08;

// Fresnel reflectance of a dielectric seen at `cos_theta` (Schlick), from the volume's index of refraction.
fn spark_schlick(cos_theta: f32, ior: f32) -> f32 {
    let r0 = (ior - 1.0) / (ior + 1.0);
    let f0 = r0 * r0;
    return f0 + (1.0 - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
}

// Shade of a transmissive surface (glass, water, ice): what is behind it, bent by its index of refraction and blurred
// by its roughness, tinted by Beer-Lambert absorption over its thickness, plus the Fresnel reflection of the
// environment. `screen_uv` is the pixel the surface covers in the transmission copy.
fn transmission_shade(screen_uv: vec2<f32>, world_pos: vec3<f32>, normal: vec3<f32>, base: vec3<f32>, roughness: f32) -> vec3<f32> {
    let n = normalize(normal);
    let v = normalize(frame.camera_pos.xyz - world_pos);
    let ior = clamp(object.glass.y, 1.0, 3.0);
    let thickness = max(object.glass.z, 0.0);
    // Entering the volume: the ray goes from air (1.0) into `ior`; `refract` returns 0 on total internal reflection.
    let bent = refract(-v, n, 1.0 / ior);
    let dir = select(bent, -v, dot(bent, bent) < 1e-8);
    let clip = frame.view_proj * vec4<f32>(world_pos + dir * thickness, 1.0);
    let ndc = clip.xy / max(clip.w, 1e-4);
    let shifted = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let inside = clip.w > 0.0 && all(shifted >= vec2<f32>(0.0)) && all(shifted <= vec2<f32>(1.0));
    let offset = select(vec2<f32>(0.0), shifted - screen_uv, inside);
    let uv = clamp(screen_uv + clamp(offset, vec2<f32>(-SPARK_REFRACTION_MAX_UV), vec2<f32>(SPARK_REFRACTION_MAX_UV)), vec2<f32>(0.0), vec2<f32>(1.0));
    // Rougher glass samples a smaller mip, which blurs what is seen through it.
    let levels = f32(max(textureNumLevels(spark_transmission_color) - 1u, 0u));
    let refracted = textureSampleLevel(spark_transmission_color, spark_sky_sampler, uv, clamp(roughness, 0.0, 1.0) * levels).rgb;
    let keep = exp(-object.glass_tint.rgb * thickness);
    let volume = refracted * keep + base * ambient_light(n) * keep;
    let r = reflect(-v, n);
    let sky = probe_specular(world_pos, r, clamp(roughness, 0.0, 1.0));
    let ssr = ssr_trace(world_pos, n, r, roughness);
    let reflection = mix(sky, ssr.rgb, ssr.a);
    // The share of light the surface reflects rather than transmits (Fresnel): stronger at grazing angles.
    return mix(volume, reflection, spark_schlick(max(dot(n, v), 0.0), ior));
}

// ─── Terrain layers ────────────────────────────────────────────
// The four layers live in a 2x2 atlas bound as `base_texture`; `object.terrain` says how many are
// used, their max height and whether the splat / normal atlas are present. `object.data` holds the
// four metres-per-repeat values and `object.info.xy` is 1 / terrain size (centred: uv = xz / size + 0.5).

// Maps a repeating layer coordinate into one atlas tile **at one mip level**. The end points sit on
// the first and last texel centre of that level, so bilinear taps never reach a neighbouring tile.
fn terrain_atlas_uv(dims: vec2<f32>, tile: u32, uv: vec2<f32>, level: f32) -> vec2<f32> {
    let level_dims = max(dims / exp2(level), vec2<f32>(1.0));
    let tile_size = level_dims * 0.5;
    let origin = vec2<f32>(f32(tile & 1u), f32(tile >> 1u)) * tile_size;
    let span = max(tile_size - vec2<f32>(1.0), vec2<f32>(0.0));
    return (origin + vec2<f32>(0.5) + fract(uv) * span) / level_dims;
}

// Hardware picks a mip from the *wrapped* coordinate, and `fract` jumps by a whole tile at every
// repeat: that sampled the coarsest mip and painted a pale line along every texture seam. Take the
// level from the unwrapped coordinate instead.
fn terrain_lod(dims: vec2<f32>, uv: vec2<f32>) -> f32 {
    let footprint = max(length(dpdx(uv) * dims), length(dpdy(uv) * dims));
    return max(0.0, log2(max(footprint, 1e-6)));
}

// Trilinear sample of one layer at a level we chose: a level's uv grid only lines up with its own
// texel centres, so each level gets its own coordinate instead of sharing the mip-0 one.
fn terrain_sample(tex: texture_2d<f32>, tile: u32, uv: vec2<f32>, lod: f32) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(tex));
    let last = log2(dims.x);
    let level = clamp(floor(lod), 0.0, last);
    let a = textureSampleLevel(tex, base_sampler, terrain_atlas_uv(dims, tile, uv, level), level);
    if (level >= last) {
        return a;
    }
    let next = level + 1.0;
    let b = textureSampleLevel(tex, base_sampler, terrain_atlas_uv(dims, tile, uv, next), next);
    return mix(a, b, lod - level);
}

fn terrain_axis_weights(n: vec3<f32>) -> vec3<f32> {
    let w = pow(abs(n), vec3<f32>(3.0));
    return w / max(w.x + w.y + w.z, 1e-5);
}

// One layer sampled triplanar: a flat face reads its top projection (sharp, no stretching on a
// gentle hill), a steep face blends the wall projections in so the texture keeps its scale.
fn terrain_layer_color(tile: u32, world: vec3<f32>, n: vec3<f32>, tiling: f32) -> vec3<f32> {
    let w = terrain_axis_weights(n);
    let dims = vec2<f32>(textureDimensions(base_texture));
    // The derivatives are taken here, outside the per-axis branches, where control flow is uniform.
    let uv_x = world.zy / tiling;
    let uv_y = world.xz / tiling;
    let uv_z = world.xy / tiling;
    let lod = vec3<f32>(terrain_lod(dims, uv_x), terrain_lod(dims, uv_y), terrain_lod(dims, uv_z));
    var color = vec3<f32>(0.0);
    if (w.x > 1e-3) { color = color + terrain_sample(base_texture, tile, uv_x, lod.x).rgb * w.x; }
    if (w.y > 1e-3) { color = color + terrain_sample(base_texture, tile, uv_y, lod.y).rgb * w.y; }
    if (w.z > 1e-3) { color = color + terrain_sample(base_texture, tile, uv_z, lod.z).rgb * w.z; }
    return color;
}

// Tangent-space normal of one layer, projected back to world space on the same three axes.
fn terrain_layer_normal(tile: u32, world: vec3<f32>, n: vec3<f32>, tiling: f32) -> vec3<f32> {
    let w = terrain_axis_weights(n);
    let dims = vec2<f32>(textureDimensions(normal_texture));
    let uv_x = world.zy / tiling;
    let uv_y = world.xz / tiling;
    let uv_z = world.xy / tiling;
    let lod = vec3<f32>(terrain_lod(dims, uv_x), terrain_lod(dims, uv_y), terrain_lod(dims, uv_z));
    var cx = vec3<f32>(0.0);
    var cy = vec3<f32>(0.0);
    var cz = vec3<f32>(0.0);
    if (w.x > 1e-3) { cx = terrain_sample(normal_texture, tile, uv_x, lod.x).rgb * 2.0 - 1.0; }
    if (w.y > 1e-3) { cy = terrain_sample(normal_texture, tile, uv_y, lod.y).rgb * 2.0 - 1.0; }
    if (w.z > 1e-3) { cz = terrain_sample(normal_texture, tile, uv_z, lod.z).rgb * 2.0 - 1.0; }
    let x_face = vec3<f32>(cx.z, cx.y, cx.x);
    let y_face = vec3<f32>(cy.x, cy.z, cy.y);
    let z_face = cz;
    return normalize(x_face * w.x + y_face * w.y + z_face * w.z);
}

// Layer weights: an RGBA splat when the terrain has one, else the slope / height recipe from the CPU
// reference (`layer_weights` in spark-core/src/terrain.rs).
fn terrain_weights(world: vec3<f32>, surface_y: f32, n: vec3<f32>) -> vec4<f32> {
    let count = u32(object.terrain.x + 0.5);
    if count <= 1u {
        return vec4<f32>(1.0, 0.0, 0.0, 0.0);
    }
    if object.terrain.z > 0.5 {
        let uv = clamp(world.xz * object.info.xy + vec2<f32>(0.5), vec2<f32>(0.0), vec2<f32>(1.0));
        let s = textureSample(orm_texture, base_sampler, uv);
        var w = vec4<f32>(s.r, s.g, s.b, s.a);
        if count < 2u { w.y = 0.0; }
        if count < 3u { w.z = 0.0; }
        if count < 4u { w.w = 0.0; }
        let sum = w.x + w.y + w.z + w.w;
        return select(vec4<f32>(1.0, 0.0, 0.0, 0.0), w / sum, sum > 1e-4);
    }
    let slope = 1.0 - abs(n.y);
    let max_height = max(object.terrain.y, 0.001);
    let height = clamp(surface_y / max_height, 0.0, 1.0);
    var w = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    if count > 1u { w.y = 0.95 * smoothstep(0.20, 0.45, slope); }
    if count > 2u { w.z = smoothstep(0.55, 0.80, height); }
    if count > 3u { w.w = 1.0 - smoothstep(-0.15 * max_height, 0.0, surface_y); }
    w.x = 1.0 - max(max(w.y, w.z), w.w);
    return w / max(w.x + w.y + w.z + w.w, 1e-5);
}

struct TerrainShade {
    color: vec3<f32>,
    normal: vec3<f32>,
};

fn terrain_shade(world: vec3<f32>, surface_y: f32, normal: vec3<f32>) -> TerrainShade {
    let n = normalize(normal);
    let w = terrain_weights(world, surface_y, n);
    let weights = array<f32, 4>(w.x, w.y, w.z, w.w);
    let tilings = array<f32, 4>(object.data.x, object.data.y, object.data.z, object.data.w);
    let has_normals = object.terrain.w > 0.5;
    let count = u32(object.terrain.x + 0.5);
    var color = vec3<f32>(0.0);
    var detail = vec3<f32>(0.0);
    // `count` is uniform per draw, so the gradients inside the samples stay in uniform control flow.
    for (var i = 0u; i < count; i = i + 1u) {
        color = color + terrain_layer_color(i, world, n, tilings[i]) * weights[i];
        if (has_normals) {
            detail = detail + terrain_layer_normal(i, world, n, tilings[i]) * weights[i];
        }
    }
    var shade = TerrainShade(color, n);
    if (has_normals && dot(detail, detail) > 1e-6) {
        shade.normal = normalize(mix(n, normalize(detail), 0.75));
    }
    return shade;
}

fn default_fragment(f: Fragment) -> vec4<f32> {
    var base_in: vec4<f32>;
    var n: vec3<f32>;
    if (object.terrain.x > 0.5) {
        // The terrain mesh stores the unskirted surface height in uv.y (metres).
        let shade = terrain_shade(f.world_pos, f.uv.y, f.normal);
        base_in = vec4<f32>(shade.color, 1.0);
        n = shade.normal;
    } else {
        // Zero cutoff is opaque. Masked and blended materials use the full interpolated alpha.
        let tint = vec4<f32>(f.vertex_color.rgb, select(1.0, f.vertex_color.a, object.emissive.a > 0.0));
        base_in = surface_color(f.uv) * tint;
        n = surface_normal(f.world_pos, f.normal, f.uv);
        let map = sample_normal_map(f.uv);
        let geometric = normalize(f.normal);
        let axis = f.tangent.xyz - geometric * dot(f.tangent.xyz, geometric);
        if object.pbr.z >= 0.5 && abs(f.tangent.w) > 0.5 && dot(axis, axis) > 1e-20 {
            let t = normalize(axis);
            let b = cross(geometric, t) * sign(f.tangent.w);
            n = normalize(t * map.x + b * map.y + geometric * map.z);
        }
    }
    let glow = object.emissive.rgb * textureSample(emissive_texture, base_sampler, f.uv).rgb;
    let sheen_maps = spark_sheen_maps(f);
    var base = base_in;
    if (frame.light_count.y > 0u && base.a >= 0.999) {
        base = vec4<f32>(apply_decals(f.world_pos, n, base.rgb), base.a);
    }
    // The cutoff is per object (Material.alpha_cutoff; blended materials use 0.004).
    if (base.a < object.emissive.a) {
        discard;
    }
    // Sampled before the branch: `textureSample` uses implicit derivatives, which WGSL only allows in uniform control
    // flow, and `object` (a module-scope private read per instance) is not uniform: Chrome rejects the sample inside
    // `if (has_orm)`. Sampling the 1x1 map of a material without ORM costs nothing and the branch only picks the value.
    // A terrain chunk reuses the ORM slot for its splat weights, so it must not read them as occlusion / roughness /
    // metal.
    let orm_sample = textureSample(orm_texture, base_sampler, f.uv).rgb;
    let has_orm = object.terrain.x < 0.5 && (u32(object.pbr.w + 0.5) & 1u) == 1u;
    var metal = select(object.pbr.x, object.pbr.x * orm_sample.b, has_orm);
    var rough = select(object.pbr.y, object.pbr.y * orm_sample.g, has_orm);
    let occlusion = select(1.0, orm_sample.r, has_orm);
    let debug = u32(frame.ibl.w + 0.5);
    let lighting_only = debug == 5u;
    if (debug != 0u && !lighting_only) {
        return vec4<f32>(debug_view(debug, f.world_pos, n, base.rgb, metal, rough), base.a);
    }
    // Share the expensive branches with the lighting view. FXC inlines the entire lighting
    // and screen-space reflection code at each call site, even when the view is disabled.
    var rgb = select(base.rgb, vec3<f32>(1.0), lighting_only);
    if (object.info.z < 0.5 || lighting_only) {
        if (object.info.w > 0.5) {
            let albedo = select(base.rgb * occlusion, vec3<f32>(1.0), lighting_only);
            rgb = spark_pbr_lighting(f.world_pos, n, albedo, select(metal, 0.0, lighting_only), select(rough, 1.0, lighting_only), sheen_maps);
        } else {
            rgb = rgb * lighting(f.world_pos, n);
        }
    }
    if (lighting_only) {
        return vec4<f32>(rgb, base.a);
    }
    rgb = rgb + glow;
    var alpha = base.a;
    if (object.glass.x > 0.0) {
        // The pane replaces the pixel (alpha 1): the blended pass draws its reflection and refraction over the opaque
        // image instead of fading whatever was blended under it.
        let screen_uv = f.clip.xy / vec2<f32>(textureDimensions(spark_transmission_color));
        let glass = transmission_shade(screen_uv, f.world_pos, n, base.rgb, rough);
        rgb = mix(rgb, glass, clamp(object.glass.x, 0.0, 1.0));
        alpha = 1.0;
    }
    return vec4<f32>(apply_fog(rgb, f.world_pos), alpha);
}

@vertex
fn spark_vs(v: VertexInput, @builtin(instance_index) spark_ii: u32) -> Fragment {
    let slot = spark_visible[spark_ii];
    object = spark_objects[slot];
    var f = SPARK_VERTEX(v);
    // Also cover older vertex shaders that build a Fragment without calling default_vertex.
    f.vertex_color = v.color;
    f.spark_instance = slot;
    return f;
}

// The back face of a double-sided surface (leaves, flags, cloth) is lit from its own side: its normal is flipped.
fn spark_facing(f: Fragment, front: bool) -> Fragment {
    var g = f;
    if (!front) {
        g.normal = -g.normal;
    }
    return g;
}

@fragment
fn spark_fs(f: Fragment, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    object = spark_objects[f.spark_instance];
    return SPARK_FRAGMENT(spark_facing(f, front));
}

// Separate entry points keep diagnostic branches out of the lit shader and preserve vertex deformation.
@fragment
fn spark_wire_fs(f: Fragment) -> @location(0) vec4<f32> {
    return vec4<f32>(0.35, 0.85, 1.0, 1.0);
}

@fragment
fn spark_overdraw_fs(f: Fragment) -> @location(0) vec4<f32> {
    object = spark_objects[f.spark_instance];
    let alpha = surface_color(f.uv).a * f.vertex_color.a;
    if (object.terrain.x < 0.5 && alpha < object.emissive.a) {
        discard;
    }
    // Linear additive channels reach full scale at 4, 16 and 64 covering fragments respectively.
    return vec4<f32>(0.25, 0.0625, 0.015625, 1.0);
}

// Depth of the surface as if the vertex shader had not moved it on screen (PS1 snapping, wobble):
// the pixel's view ray hits the triangle's own plane (spanned by the interpolated world_pos).
// Two nearly coplanar surfaces (a poster on a wall) then keep their true order instead of
// flickering through each other while the camera moves.
fn spark_plane_depth(f: Fragment) -> f32 {
    let n = cross(dpdx(f.world_pos), dpdy(f.world_pos));
    let raster = f.clip.z;
    let len = length(n);
    if (len < 1e-14) {
        return raster;
    }
    let uv = f.clip.xy / frame.screen.xy;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let a = frame.inv_view_proj * vec4<f32>(ndc, 1.0, 1.0);   // near plane (reversed depth)
    let b = frame.inv_view_proj * vec4<f32>(ndc, 0.0, 1.0);   // far plane
    let o = a.xyz / a.w;
    let dir = normalize(b.xyz / b.w - o);
    let nn = n / len;
    let c = dot(dir, nn);
    if (abs(c) < 0.02) {
        return raster;   // seen edge-on: keep the rasterized depth
    }
    let p = o + dir * (dot(f.world_pos - o, nn) / c);
    let clip = frame.view_proj * vec4<f32>(p, 1.0);
    if (clip.w <= 0.0) {
        return raster;
    }
    return clamp(clip.z / clip.w, 0.0, 1.0);
}

struct SparkStableOut {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

@fragment
fn spark_fs_stable(f: Fragment, @builtin(front_facing) front: bool) -> SparkStableOut {
    object = spark_objects[f.spark_instance];
    var o: SparkStableOut;
    o.depth = spark_plane_depth(f);
    o.color = SPARK_FRAGMENT(spark_facing(f, front));
    return o;
}

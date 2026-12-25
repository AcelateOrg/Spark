
// `object` and the way to it: see object.wgsl.
// Sun shadow map (see `sun_shadow`).
@group(0) @binding(1) var spark_shadow_map: texture_depth_2d_array;
// The comparison sampler and the lamp shadows live in sky.wgsl so the fog can test the same shadows.
// Visible lamps of this frame: `lights` (group 0 binding 6) is declared in sky.wgsl, which the sky pass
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
// Relief of the surface (R, 1 = on the surface), fine color and fine normals (see `spark_parallax`, `spark_detail`).
@group(2) @binding(5) var height_texture: texture_2d<f32>;
@group(2) @binding(6) var detail_texture: texture_2d<f32>;
@group(2) @binding(7) var detail_normal_texture: texture_2d<f32>;
// Coordinates of the maps of an imported material (MapTable in spark-types). `rows`: two per map in the order of the
// SPARK_MAP_ constants, the matrix in xyz and in w of the first whether it reads the second UV set.
struct SparkUvMaps {
    rows: array<vec4<f32>, 8>,
    info: vec4<f32>,   // strength of the normal map, occlusion has coordinates of its own
};
@group(2) @binding(8) var<uniform> spark_uv_maps: SparkUvMaps;
// Off in the pipelines of all other materials: they do not pay for any of it.
override SPARK_UV_MAPS: bool = false;
const SPARK_MAP_NORMAL: u32 = 0u;
const SPARK_MAP_METALLIC_ROUGHNESS: u32 = 1u;
const SPARK_MAP_OCCLUSION: u32 = 2u;
const SPARK_MAP_EMISSIVE: u32 = 3u;
@group(3) @binding(0) var<uniform> params: Params;
@group(3) @binding(1) var texture1: texture_2d<f32>;
@group(3) @binding(2) var texture2: texture_2d<f32>;
@group(3) @binding(3) var linear_sampler: sampler;
@group(3) @binding(4) var nearest_sampler: sampler;
@group(3) @binding(5) var<storage, read> buffer1: array<vec4<f32>>;
@group(3) @binding(6) var<storage, read> buffer2: array<vec4<f32>>;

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
    @location(7) uv2: vec2<f32>,          // second UV set with the same tiling; `uv` where the mesh has none
    @location(8) light_uv: vec2<f32>,     // place on the picture of its baked light, engine-managed
};

// Where a map of the material is read at this pixel (SPARK_MAP_NORMAL, ...). Everything but an imported model that says
// otherwise reads all its maps at `f.uv`.
fn spark_map_uv(f: Fragment, map: u32) -> vec2<f32> {
    if (!SPARK_UV_MAPS) {
        return f.uv;
    }
    let u = spark_uv_maps.rows[map * 2u];
    let v = spark_uv_maps.rows[map * 2u + 1u];
    let at = vec3<f32>(select(f.uv, f.uv2, u.w > 0.5), 1.0);
    return vec2<f32>(dot(u.xyz, at), dot(v.xyz, at));
}

// Coordinates of a map and how they change from pixel to pixel.
struct SparkMapped {
    uv: vec2<f32>,
    dx: vec2<f32>,
    dy: vec2<f32>,
};

// `grad`, `grad2`: derivatives of f.uv and f.uv2 (x in xy, y in zw).
fn spark_mapped(f: Fragment, map: u32, grad: vec4<f32>, grad2: vec4<f32>) -> SparkMapped {
    if (!SPARK_UV_MAPS) {
        return SparkMapped(f.uv, grad.xy, grad.zw);
    }
    let u = spark_uv_maps.rows[map * 2u];
    let v = spark_uv_maps.rows[map * 2u + 1u].xy;
    let g = select(grad, grad2, u.w > 0.5);
    return SparkMapped(
        spark_map_uv(f, map),
        vec2<f32>(dot(u.xy, g.xy), dot(v, g.xy)),
        vec2<f32>(dot(u.xy, g.zw), dot(v, g.zw)),
    );
}

// KHR_texture_transform: scale, rotate about (0,0), then translate; the image origin is top left.
// Apply this affine mapping before interpolation, so each map gets its own gradients and mip selection.
fn spark_sheen_uv(uv: vec2<f32>, mapping: vec4<f32>, angle: f32) -> vec2<f32> {
    let dir = vec2<f32>(cos(angle), sin(angle));
    let scaled = uv * mapping.zw;
    // Counterclockwise as seen on the image, whose v points down.
    return mapping.xy + vec2<f32>(dir.x, -dir.y) * scaled.x + dir.yx * scaled.y;
}

// The texture offset of the material: two numbers of 12 bits, 1/4096 of a repeat each, in one float.
fn spark_texture_offset() -> vec2<f32> {
    let packed = object.subsurface_tint.a;
    let u = floor(packed / 4096.0);
    return vec2<f32>(u, packed - u * 4096.0) / 4096.0;
}

fn default_vertex(v: VertexInput) -> Fragment {
    var f: Fragment;
    let world = vec4<f32>(spark_sway((object.model * vec4<f32>(v.position, 1.0)).xyz), 1.0);
    f.clip = frame.view_proj * world;
    f.world_pos = world.xyz;
    f.normal = (object.normal_matrix * vec4<f32>(v.normal, 0.0)).xyz;
    // Terrain stores the surface height in uv.y (metres) for the layer rules; scaling that by 1 / terrain size
    // turned every height into a few centimetres, so the height layers never fired.
    f.uv = select(v.uv * object.info.xy + spark_texture_offset(), v.uv, object.terrain.x > 0.5);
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

// ─── Ray tracing (crates/spark-render/src/raytrace) ───

// What rays found for this pixel. The entry point of traced surfaces fills it in (surface_raytrace.wgsl); left empty,
// everything below works as without rays.
struct SparkTraced {
    sun: vec3<f32>,         // known (0 / 1), light that arrives, some caster is only in the shadow map (0 / 1)
    reflection: vec4<f32>,  // rgb = the scene along the reflected ray, a = share of it that is no sky
    light: vec4<f32>,       // rgb = bounced light, a = share of the sky that is hidden
    known: vec3<f32>,       // reflection (0 / 1), light (0 / 1), strength of the bounced light
    roughness: f32,         // the reflection was traced for this one
};
var<private> spark_traced: SparkTraced;
// Light index + 1 and the light that arrives, per traced lamp.
var<private> spark_traced_lamps: array<vec2<f32>, 7>;
// The pass before the rays only asks for the normal and the roughness of a surface.
var<private> spark_wants_surface: bool = false;
var<private> spark_told_surface: vec4<f32>;

fn spark_tell_surface(n: vec3<f32>, roughness: f32) {
    let coated = object.coat.x > 0.05;
    spark_told_surface = vec4<f32>(normalize(n), clamp(select(roughness, min(roughness, object.coat.y), coated), 0.0, 1.0));
}

// Light of lamp `i` that arrives, or -1 when no ray was traced to it.
fn spark_traced_lamp(i: u32) -> f32 {
    for (var k = 0u; k < 7u; k = k + 1u) {
        if (u32(spark_traced_lamps[k].x + 0.5) == i + 1u) {
            return spark_traced_lamps[k].y;
        }
    }
    return -1.0;
}

fn spark_sun_contact(world_pos: vec3<f32>, n: vec3<f32>, to_sun: vec3<f32>) -> f32 {
    if (spark_traced.sun.x > 0.5) {
        return 1.0;
    }
    return contact_shadow(world_pos, n, to_sun, frame.gi.w, false);
}

// How much sun reaches a point: 1 = lit, 0 = in shadow (contact-hardening PCSS, fades out at the shadow distance).
fn sun_shadow(world_pos: vec3<f32>, normal: vec3<f32>) -> f32 {
    return spark_mesh_shadow(world_pos, normal) * cloud_shadow(world_pos);
}

// The shadow of the scene's own geometry.
fn spark_mesh_shadow(world_pos: vec3<f32>, normal: vec3<f32>) -> f32 {
    if (spark_traced.sun.x > 0.5) {
        if (spark_traced.sun.z < 0.5 || spark_traced.sun.y <= 0.0) {
            return spark_traced.sun.y;
        }
        return min(spark_traced.sun.y, spark_mapped_shadow(world_pos, normal));
    }
    return spark_mapped_shadow(world_pos, normal);
}

fn spark_mapped_shadow(world_pos: vec3<f32>, normal: vec3<f32>) -> f32 {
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
    let traced = spark_traced_lamp(i);
    if (traced >= 0.0) {
        if (spark_traced.sun.z < 0.5 || traced <= 0.0) {
            return traced;
        }
        return min(traced, spark_mapped_light_shadow(i, world_pos, normal));
    }
    return spark_mapped_light_shadow(i, world_pos, normal);
}

fn spark_mapped_light_shadow(i: u32, world_pos: vec3<f32>, normal: vec3<f32>) -> f32 {
    let li = lights[i];
    if (frame.light_shadow.x < 0.5 || li.params.y < 0.5) {
        return 1.0;
    }
    // normal offset of ~1.5 texels at this distance
    let first = spark_lamp_face(spark_lamp_face_index(li, world_pos));
    let p = world_pos + normalize(normal) * (3.0 * first.info.x * first.info.y * distance(world_pos, li.position.xyz));
    let face = spark_lamp_face(spark_lamp_face_index(li, p));
    let c4 = face.view_proj * vec4<f32>(p, 1.0);
    if (c4.w <= 1e-5) {
        return 1.0;
    }
    let c = c4.xyz / c4.w;
    let uv = vec2<f32>(c.x * 0.5 + 0.5, 0.5 - c.y * 0.5);
    let texel = face.info.x;
    let page = i32(face.tile.w);
    let lo = vec2<f32>(texel * 0.5);
    let hi = vec2<f32>(1.0 - texel * 0.5);
    let depth = c.z - 0.00015;
    var sum = 0.0;
    if (frame.light_shadow.z < 0.5) {
        // graphics.light_shadow_soft = false: 4 bilinear compares (2x2 texels each) ~1.5 texels apart
        for (var k = 0u; k < 4u; k = k + 1u) {
            let off = vec2<f32>(f32(k & 1u) - 0.5, f32(k >> 1u) - 0.5) * 1.5 * texel;
            let at = face.tile.xy + clamp(uv + off, lo, hi) * face.tile.z;
            sum = sum + textureSampleCompareLevel(spark_light_shadow_map, spark_shadow_sampler, at, page, depth);
        }
        return sum / 4.0;
    }
    // Soft: 12 taps of the rotated Poisson disk, 2 texels across: round, noise-free under TAA, no 3x3 grid steps.
    let rot = spark_disk_rotation(world_pos);
    var radius = 2.0 * texel;
    if (li.color.w > 1.5) {
        // A rectangle has a size: its penumbra grows with the distance between the blocker and the surface.
        let size = max(li.right.w, bitcast<f32>(li.extra.w));
        let reach = min(size / max(face.info.y * c4.w, 1e-3) * 0.5, 0.15);
        let pixels = vec2<f32>(textureDimensions(spark_light_shadow_map).xy);
        var blockers = 0.0;
        var near = 0.0;
        for (var k = 0u; k < 12u; k = k + 1u) {
            let at = face.tile.xy + clamp(uv + rot * SPARK_POISSON[k] * reach, lo, hi) * face.tile.z;
            let d = textureLoad(spark_light_shadow_map, vec2<i32>(at * pixels), page, 0);
            if (d < depth) {
                blockers = blockers + 1.0;
                near = near + d;
            }
        }
        if (blockers < 0.5) {
            return 1.0;
        }
        // Depth back to meters: z = far / (far - near) * (1 - near / distance), with a near plane of 5 cm.
        let far = max(li.position.w, 0.2);
        let blocker = 0.05 / max(1.0 - near / blockers * (far - 0.05) / far, 1e-5);
        let open = size * max(c4.w - blocker, 0.0) / max(blocker, 0.05);
        radius = clamp(open / max(2.0 * face.info.y * c4.w, 1e-3), radius, 0.15);
    }
    for (var k = 0u; k < 12u; k = k + 1u) {
        let at = face.tile.xy + clamp(uv + rot * SPARK_POISSON[k] * radius, lo, hi) * face.tile.z;
        sum = sum + textureSampleCompareLevel(spark_light_shadow_map, spark_shadow_sampler, at, page, depth);
    }
    return sum / 12.0;
}

// Whether light `li` and this object share a render layer.
fn spark_shares_layer(layers: u32) -> bool {
    return (layers & u32(object.relief.w + 0.5)) != 0u;
}

// ─── Rectangle lights ──────────────────────────────────────────

// What a rectangle light does to a point: `dir` = where its light comes from on average, `amount` = 0..1, the share of
// the hemisphere it fills (cosine weighted), `diffuse` = the same for a surface with the given normal, with the part
// below the horizon cut off.
struct SparkRect {
    dir: vec3<f32>,
    amount: f32,
    diffuse: f32,
};

// Integral of the cosine along one edge of a polygon on the unit sphere (Heitz et al. 2016), with acos fitted.
fn spark_rect_edge(a: vec3<f32>, b: vec3<f32>) -> vec3<f32> {
    let x = dot(a, b);
    let y = abs(x);
    let v = (0.8543985 + (0.4965155 + 0.0145206 * y) * y) / (3.4175940 + (4.1616724 + y) * y);
    return cross(a, b) * select(0.5 * inverseSqrt(max(1.0 - x * x, 1e-7)) - v, v, x > 0.0);
}

fn spark_rect_light(li: Light, p: vec3<f32>, n: vec3<f32>) -> SparkRect {
    let to_center = li.position.xyz - p;
    // It shines out of its front only.
    if (dot(to_center, li.direction.xyz) >= 0.0) {
        return SparkRect(n, 0.0, 0.0);
    }
    let x = li.right.xyz * li.right.w;
    let y = cross(li.right.xyz, li.direction.xyz) * bitcast<f32>(li.extra.w);
    let a = normalize(to_center - x - y);
    let b = normalize(to_center + x - y);
    let c = normalize(to_center + x + y);
    let d = normalize(to_center - x + y);
    var f = spark_rect_edge(a, b) + spark_rect_edge(b, c) + spark_rect_edge(c, d) + spark_rect_edge(d, a);
    f = f * sign(dot(f, to_center));
    let amount = length(f);
    if (amount < 1e-6) {
        return SparkRect(n, 0.0, 0.0);
    }
    // A sphere of the same size and direction has a closed form for the part above the horizon.
    let diffuse = max((amount * amount + dot(f, n)) / (amount + 1.0), 0.0);
    return SparkRect(f / amount, amount, diffuse);
}

// Highlight of a rectangle: the point of it closest to the mirrored view ray, with the lobe widened by its size.
fn spark_rect_specular(li: Light, p: vec3<f32>, n: vec3<f32>, v: vec3<f32>, amount: f32, f0: vec3<f32>, roughness: f32) -> vec3<f32> {
    let r = reflect(-v, n);
    let to_center = li.position.xyz - p;
    let along = dot(r, li.direction.xyz);
    // Where the mirrored ray meets the plane of the light; a ray that misses it takes the nearest edge.
    let t = select(1e3, dot(to_center, li.direction.xyz) / min(along, -1e-4), along < -1e-4);
    let hit = r * min(t, 1e3) - to_center;
    let up = cross(li.right.xyz, li.direction.xyz);
    let half = vec2<f32>(li.right.w, bitcast<f32>(li.extra.w));
    let q = clamp(vec2<f32>(dot(hit, li.right.xyz), dot(hit, up)), -half, half);
    let l = normalize(to_center + li.right.xyz * q.x + up * q.y);
    let n_dot_l = max(dot(n, l), 0.0);
    if (n_dot_l <= 0.0) {
        return vec3<f32>(0.0);
    }
    let h = normalize(v + l);
    let alpha = max(roughness * roughness, 1e-3);
    let wide = min(alpha + 0.5 * sqrt(amount), 1.0);
    let lobe = distribution_ggx(max(dot(n, h), 0.0), alpha) * (alpha * alpha) / (wide * wide);
    let vis = visibility_smith(max(dot(n, v), 1e-4), n_dot_l, alpha);
    return lobe * vis * fresnel_schlick(clamp(dot(v, h), 0.0, 1.0), f0) * PI * amount * n_dot_l;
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

// (offset, count) of the decal list of the cluster of that point, oldest first.
fn cluster_decal_range(world_pos: vec3<f32>) -> vec2<u32> {
    let at = clusters[4] + cluster_index(world_pos) * clusters[3];
    return vec2<u32>(clusters[at + 2u], clusters[at + 3u]);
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
    if (frame.gi.z <= 0.0 || reach <= 0.0 || dot(n, l) <= 0.0 || visibility <= 0.0 || *rays >= 2u || spark_traced_lamp(i) >= 0.0) {
        return visibility;
    }
    *rays = *rays + 1u;
    return visibility * contact_shadow(p, n, l, reach, true);
}

// ─── Light worked out ahead of time (crates/spark-core/src/lightmap.rs) ───

// Three pictures per page: light, share of the sky, direction the light comes from.
@group(0) @binding(26) var spark_baked_light: texture_2d_array<f32>;
var<private> spark_light_uv: vec2<f32>;
var<private> spark_light_normal: vec3<f32>;

fn spark_is_baked() -> bool {
    return object.light.x > 0.0;
}

// Diffuse light from all around. `sky` is what an open place gets from the sky; baked surfaces know how much of it
// reaches them and what comes from everything else.
fn spark_indirect(n: vec3<f32>, sky: vec3<f32>) -> vec3<f32> {
    if (!spark_is_baked()) {
        return sky;
    }
    let page = floor(object.light.z);
    let uv = vec2<f32>(object.light.z - page, object.light.w) + spark_light_uv * object.light.xy;
    let layer = i32(page) * 3;
    let light = textureSampleLevel(spark_baked_light, spark_sky_sampler, uv, layer, 0.0).rgb;
    let share = textureSampleLevel(spark_baked_light, spark_sky_sampler, uv, layer + 1, 0.0).rgb;
    let origin = textureSampleLevel(spark_baked_light, spark_sky_sampler, uv, layer + 2, 0.0).rgb * 2.0 - 1.0;
    // Bumps that turn towards the light catch more of it.
    let bump = (0.5 + 0.5 * dot(n, origin)) / max(0.5 + 0.5 * dot(spark_light_normal, origin), 0.1);
    spark_sky_seen = clamp(dot(share, vec3<f32>(0.4)), 0.0, 1.0);
    return light * bump + sky * share;
}

// Light arriving at a point: ambient + sun (with shadows) + lamps (linear rgb).
fn lighting(world_pos: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let n = normalize(normal);
    if (spark_wants_surface) {
        spark_tell_surface(n, 1.0);
        return vec3<f32>(0.0);
    }
    let sun = max(dot(n, normalize(-frame.sun_dir.xyz)), 0.0);
    var light = spark_indirect(n, ambient_light(n));
    if (spark_traced.known.y > 0.5 && !spark_is_baked()) {
        light = light + (spark_traced.light.rgb - light) * spark_traced.light.a;
    }
    if (sun > 0.0 && spark_shares_layer(u32(frame.sun_dir.w))) {
        light = light + frame.sun_color.rgb * sun * sun_shadow(world_pos, n) * spark_sun_in_water(world_pos);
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
        if (dist >= range || !spark_shares_layer(li.extra.x) || (li.params.w > 0.5 && spark_is_baked())) {
            continue;
        }
        let ldir = to_light / max(dist, 0.0001);
        let x = dist / range;
        let window = clamp(1.0 - x * x, 0.0, 1.0);
        if (li.color.w > 1.5) {
            let rect = spark_rect_light(li, world_pos, n);
            if (rect.diffuse > 0.0) {
                let visibility = local_visibility(i, world_pos, n, rect.dir, dist, &contact_rays);
                light = light + li.color.rgb * spark_lamp_picture(li, -ldir) * (window * window * rect.diffuse * visibility);
            }
            continue;
        }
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
        light = light + li.color.rgb * spark_lamp_picture(li, -ldir) * (att * lambert * visibility);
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
// (OpenGL convention, green = up the image). Tangents come from screen-space derivatives (no tangent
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
    // dpdy points down the screen, so `t` and `b` run against U and V: that is the image's up for `b`.
    let mapped = normalize(-t * inv * tn.x + b * inv * tn.y + n * tn.z);
    // No normal map, or degenerate UVs (no tangent frame): keep the geometric normal.
    return select(mapped, n, object.pbr.z < 0.5 || scale < 1e-20);
}

// ─── Relief and detail ─────────────────────────────────────────

// Directions of the texture's U and V on the surface (world space) and the normal, from screen derivatives.
struct SparkFrame {
    u: vec3<f32>,
    v: vec3<f32>,
    n: vec3<f32>,
};

fn spark_uv_frame(n: vec3<f32>, dp1: vec3<f32>, dp2: vec3<f32>, dx: vec2<f32>, dy: vec2<f32>) -> SparkFrame {
    let dp2perp = cross(dp2, n);
    let dp1perp = cross(n, dp1);
    let u = dp2perp * dx.x + dp1perp * dy.x;
    let v = dp2perp * dx.y + dp1perp * dy.y;
    // One scale for both keeps the aspect of a stretched texture; degenerate coordinates give zero vectors.
    let scale = max(dot(u, u), dot(v, v));
    let inv = select(inverseSqrt(max(scale, 1e-30)), 0.0, scale < 1e-20);
    // Negated because dpdy points down the screen.
    return SparkFrame(-u * inv, -v * inv, n);
}

// Where a view ray really meets the relief of the height map: the texture coordinate to shade instead of `uv`.
fn spark_parallax(uv: vec2<f32>, view: vec3<f32>, axes: SparkFrame, dx: vec2<f32>, dy: vec2<f32>) -> vec2<f32> {
    let facing = max(dot(view, axes.n), 0.05);
    // From far away a texel covers more than the relief is deep: nothing to see, nothing to march.
    let blur = max(length(dx), length(dy));
    let depth = object.relief.x * (1.0 - smoothstep(0.02, 0.06, blur));
    if (depth <= 0.0) {
        return uv;
    }
    // The way across the texture while the ray sinks to the bottom, limited at grazing angles.
    var across = -vec2<f32>(dot(view, axes.u), dot(view, axes.v)) / facing * depth;
    across = across * min(1.0, 4.0 * depth / max(length(across), 1e-6));
    let steps = mix(48.0, 12.0, facing);
    let step = 1.0 / steps;
    var last = 0.0;
    var above = 1.0;
    for (var t = step; t < 1.0 + step; t = t + step) {
        let ray = 1.0 - t;
        let height = textureSampleGrad(height_texture, base_sampler, uv + across * t, dx, dy).r;
        let gap = ray - height;
        if (gap <= 0.0) {
            // Between the last point above the relief and this one below it.
            return uv + across * mix(last, t, above / max(above - gap, 1e-5));
        }
        last = t;
        above = gap;
    }
    return uv + across;
}

// Tangent-space normal `base` with the material's fine relief added.
fn spark_detail_normal(base: vec3<f32>, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec3<f32> {
    let k = object.detail.x;
    var fine = textureSampleGrad(detail_normal_texture, base_sampler, uv * k, dx * k, dy * k).xyz * 2.0 - 1.0;
    if (object.detail.w > 0.5) {
        fine.z = sqrt(max(1.0 - dot(fine.xy, fine.xy), 0.0));
    }
    return normalize(vec3<f32>(base.xy + fine.xy * object.detail.z, base.z * max(fine.z, 0.01)));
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

// Stretch of the highlights of this pixel: the direction along the surface and the amount (0 = round). Set by the
// built-in shader; a shader of your own can call `set_anisotropy`.
var<private> spark_stretch: vec4<f32>;

// Stretches the highlights of the `pbr_*` functions along `tangent` (world space): amount -1..1, 0 = round.
fn set_anisotropy(tangent: vec3<f32>, amount: f32) {
    spark_stretch = vec4<f32>(tangent, clamp(amount, -1.0, 1.0));
}

// GGX distribution times visibility, stretched along `spark_stretch` when the material asks for it (Burley 2012,
// Heitz 2014).
fn spark_specular_lobe(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, h: vec3<f32>, n_dot_v: f32, n_dot_l: f32, alpha: f32) -> f32 {
    let n_dot_h = max(dot(n, h), 0.0);
    if (spark_stretch.w == 0.0) {
        return distribution_ggx(n_dot_h, alpha) * visibility_smith(n_dot_v, n_dot_l, alpha);
    }
    let t = normalize(spark_stretch.xyz - n * dot(spark_stretch.xyz, n) + vec3<f32>(1e-6, 0.0, 0.0));
    let b = cross(n, t);
    let at = max(alpha * (1.0 + spark_stretch.w), 1e-3);
    let ab = max(alpha * (1.0 - spark_stretch.w), 1e-3);
    let a2 = at * ab;
    let d = vec3<f32>(ab * dot(t, h), at * dot(b, h), a2 * n_dot_h);
    let w = a2 / max(dot(d, d), 1e-12);
    let gv = n_dot_l * length(vec3<f32>(at * dot(t, v), ab * dot(b, v), n_dot_v));
    let gl = n_dot_v * length(vec3<f32>(at * dot(t, l), ab * dot(b, l), n_dot_l));
    return a2 * w * w / PI * (0.5 / max(gv + gl, 1e-7));
}

// Direction whose environment a surface reflects. A stretched highlight sees it as if the normal leaned towards the
// viewer across the stretch.
fn spark_reflection(n: vec3<f32>, v: vec3<f32>, roughness: f32) -> vec3<f32> {
    if (spark_stretch.w == 0.0) {
        return reflect(-v, n);
    }
    let along = normalize(spark_stretch.xyz - n * dot(spark_stretch.xyz, n) + vec3<f32>(1e-6, 0.0, 0.0));
    let axis = select(along, cross(n, along), spark_stretch.w > 0.0);
    let bent = cross(cross(axis, v), axis);
    let amount = abs(spark_stretch.w) * clamp(roughness * 5.0, 0.0, 1.0);
    return reflect(-v, normalize(mix(n, normalize(bent + n * 1e-4), amount * 0.75)));
}

// Schlick Fresnel.
fn fresnel_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
}

// Reflected light for one light direction `l` with irradiance `radiance` (light color * attenuation).
// Light colors use the same convention as the classic shader: a white light at normal incidence
// lights a white diffuse surface to its full color (the BRDF is scaled by PI).
// ─── Flat mirrors (crates/spark-render/src/mirrors.rs) ───

@group(0) @binding(24) var spark_mirrors: texture_2d_array<f32>;

// What a flat mirror (`mat:with_mirror()`) shows at this point: rgb = color, a = how much of it (0 = no mirror here). `n`
// may ripple: the picture is bent along.
fn mirror_color(world_pos: vec3<f32>, n: vec3<f32>, roughness: f32) -> vec4<f32> {
    let code = u32(object.film.w + 0.5);
    if (code == 0u) {
        return vec4<f32>(0.0);
    }
    let away = frame.camera_pos.xyz - world_pos;
    let v = normalize(away);
    let axis = code >> 3u;
    var plane = normalize(object.normal_matrix[axis].xyz);
    if (dot(plane, v) < 0.0) {
        plane = -plane;
    }
    // The point a little along the reflected ray, seen through the mirror.
    let r = reflect(-v, n);
    let q = world_pos + (r - 2.0 * dot(r, plane) * plane) * (0.5 + 0.1 * length(away));
    let clip = frame.view_proj * vec4<f32>(q, 1.0);
    let share = smoothstep(0.3, 0.7, dot(n, plane)) * (1.0 - smoothstep(0.35, 0.7, roughness));
    if (clip.w <= 1e-4 || share <= 0.0) {
        return vec4<f32>(0.0);
    }
    let ndc = clip.xy / clip.w;
    // Left and right are swapped in the picture.
    let uv = clamp(vec2<f32>(0.5 - ndc.x * 0.5, 0.5 - ndc.y * 0.5), vec2<f32>(0.0), vec2<f32>(1.0));
    let level = max(roughness - 0.05, 0.0) * 2.2 * f32(textureNumLevels(spark_mirrors) - 1u);
    return vec4<f32>(textureSampleLevel(spark_mirrors, spark_sky_sampler, uv, i32(code & 7u) - 1, level).rgb, share);
}

// The scene itself where the reflection is known: in a flat mirror, or found on the screen. a = how much of it.
fn spark_seen_reflection(world_pos: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32) -> vec4<f32> {
    let mirror = mirror_color(world_pos, n, roughness);
    if (mirror.a >= 1.0) {
        return mirror;
    }
    var ssr: vec4<f32>;
    if (spark_traced.known.x > 0.5) {
        // One ray per pixel serves the sharpest layer of the surface. A much rougher one keeps the blurred surroundings.
        ssr = spark_traced.reflection;
        ssr.a = ssr.a * (1.0 - smoothstep(0.1, 0.3, abs(roughness - spark_traced.roughness)));
    } else {
        ssr = ssr_trace(world_pos, n, r, roughness);
    }
    return vec4<f32>(mix(ssr.rgb, mirror.rgb, mirror.a), mix(ssr.a, 1.0, mirror.a));
}

// ─── Thin film: soap, petrol, beetles ───
// Belcour and Barla, "A Practical Extension to Microfacet Theory for the Modeling of Varying Iridescence" (2017), as the
// glTF extension KHR_materials_iridescence describes it.

// What the film reflects head-on at this pixel's view angle, and how much of it there is.
var<private> spark_film: vec4<f32>;

fn spark_base_reflectance(base: vec3<f32>, metallic: f32) -> vec3<f32> {
    return mix(mix(vec3<f32>(0.04), base, metallic), spark_film.rgb, spark_film.a);
}

// Response of the eye to light that has travelled `path` nanometres further, in linear sRGB.
fn spark_film_color(path: f32, shift: vec3<f32>) -> vec3<f32> {
    let phase = 2.0 * PI * path * 1e-9;
    let value = vec3<f32>(5.4856e-13, 4.4201e-13, 5.2481e-13);
    let place = vec3<f32>(1.6810e6, 1.7953e6, 2.2084e6);
    let spread = vec3<f32>(4.3278e9, 9.3046e9, 6.6121e9);
    var xyz = value * sqrt(2.0 * PI * spread) * cos(place * phase + shift) * exp(-phase * phase * spread);
    xyz.x += 9.7470e-14 * sqrt(2.0 * PI * 4.5282e9) * cos(2.2399e6 * phase + shift.x) * exp(-4.5282e9 * phase * phase);
    let to_rgb = mat3x3<f32>(
        vec3<f32>(3.2404542, -0.9692660, 0.0556434),
        vec3<f32>(-1.5371385, 1.8760108, -0.2040259),
        vec3<f32>(-0.4985314, 0.0415560, 1.0572252),
    );
    return to_rgb * (xyz / 1.0685e-7);
}

fn spark_film_reflectance(n_dot_v: f32, f0: vec3<f32>) -> vec3<f32> {
    // A film thinner than light can tell fades into air.
    let ior = mix(1.0, object.film.z, smoothstep(0.0, 0.03, object.film.y));
    let inside2 = 1.0 - (1.0 - n_dot_v * n_dot_v) / (ior * ior);
    if (inside2 < 0.0) {
        return vec3<f32>(1.0);
    }
    let inside = sqrt(inside2);
    let top0 = pow((ior - 1.0) / (ior + 1.0), 2.0);
    let top = fresnel_schlick(n_dot_v, vec3<f32>(top0)).x;
    let through = 1.0 - top;
    let root = sqrt(clamp(f0, vec3<f32>(0.0), vec3<f32>(0.9999)));
    let below = (1.0 + root) / (1.0 - root);
    let floor0 = pow((below - ior) / (below + ior), vec3<f32>(2.0));
    let bottom = fresnel_schlick(inside, floor0);
    let shift = vec3<f32>(PI) + select(vec3<f32>(0.0), vec3<f32>(PI), below < vec3<f32>(ior));
    let path = 2.0 * ior * object.film.y * inside;
    let both = clamp(top * bottom, vec3<f32>(1e-5), vec3<f32>(0.9999));
    let step = sqrt(both);
    let bounced = through * through * bottom / (1.0 - both);
    var sum = top + bounced;
    var weight = bounced - through;
    for (var m = 1.0; m < 2.5; m += 1.0) {
        weight *= step;
        sum += weight * 2.0 * spark_film_color(m * path, m * shift);
    }
    return max(sum, vec3<f32>(0.0));
}

// Prepares `spark_film` for a pixel.
fn spark_set_film(n_dot_v: f32, base: vec3<f32>, metallic: f32) {
    spark_film = vec4<f32>(0.0);
    if (object.film.x <= 0.0) {
        return;
    }
    let seen = spark_film_reflectance(n_dot_v, mix(vec3<f32>(0.04), base, metallic));
    // The lighting raises reflectance towards the edge by itself: take that share out.
    let edge = clamp(pow(1.0 - n_dot_v, 5.0), 0.0, 0.95);
    spark_film = vec4<f32>(clamp((seen - edge) / (1.0 - edge), vec3<f32>(0.0), vec3<f32>(1.0)), min(object.film.x, 1.0));
}

fn pbr_direct(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, radiance: vec3<f32>, base: vec3<f32>, metallic: f32, roughness: f32) -> vec3<f32> {
    let n_dot_l = max(dot(n, l), 0.0);
    let n_dot_v = max(dot(n, v), 1e-4);
    let sss = clamp(object.subsurface.x, 0.0, 1.0);
    let f0 = spark_base_reflectance(base, metallic);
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
    let v_dot_h = clamp(dot(v, h), 0.0, 1.0);
    let alpha = max(roughness * roughness, 1e-4);
    let f = fresnel_schlick(v_dot_h, f0);
    let specular = spark_specular_lobe(n, v, l, h, n_dot_v, n_dot_l, alpha) * f;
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
    let f0 = spark_base_reflectance(base, metallic);
    let r = spark_reflection(n, v, roughness);
    if (frame.sky.z > 0.0 && frame.ibl.x > 0.0) {
        let ab = ibl_brdf(n_dot_v, roughness);
        // Multiple scattering (Fdez-Aguera 2019): single-scatter GGX loses up to a third of the energy of a rough
        // metal; adding it back keeps rough gold gold instead of grey.
        let energy = vec3<f32>(1.0) + f0 * (1.0 / max(ab.x + ab.y, 1e-3) - 1.0);
        let specular = (f0 * ab.x + vec3<f32>(ab.y)) * energy;
        let diffuse = spark_indirect(n, ibl_diffuse(n) * frame.sky.z) * (vec3<f32>(1.0) - specular) * (1.0 - metallic) * base;
        return diffuse + probe_specular(world_pos, r, roughness) * specular;
    }
    // No sky lighting (or no prefiltered maps): a flat split by the normal-incidence Fresnel.
    let specular = f0;
    let diffuse = spark_indirect(n, ambient_light(n)) * (vec3<f32>(1.0) - specular) * (1.0 - metallic) * base;
    return diffuse + probe_specular(world_pos, r, roughness) * specular;
}

// Full PBR lighting of a surface point: ambient + sun (with shadows) + lamps.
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
    let dx = dpdx(uv) * frame.light_shadow.y;
    let dy = dpdy(uv) * frame.light_shadow.y;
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
    if (spark_wants_surface) {
        spark_tell_surface(n, roughness);
        return vec3<f32>(0.0);
    }
    let v = normalize(frame.camera_pos.xyz - world_pos);
    let r = clamp(roughness, 0.045, 1.0); // a perfect mirror has no highlight for point lights
    let m = clamp(metallic, 0.0, 1.0);
    spark_set_film(clamp(dot(n, v), 1e-4, 1.0), base, m);
    var rgb = pbr_ambient(world_pos, n, v, base, m, r);
    // Diffuse GI from the irradiance probe grid (`graphics.gi_probes`): light bounced by nearby geometry, including
    // geometry off screen. It is added to the sky's indirect light; SSGI below still adds screen-space detail.
    // Baked surfaces already have both.
    var probe = vec4<f32>(0.0);
    var gi = vec4<f32>(0.0);
    if (!spark_is_baked()) {
        probe = probe_irradiance(world_pos, n);
        if (spark_traced.known.y > 0.5) {
            gi = spark_traced.light;
            probe.a = probe.a * (1.0 - spark_traced.known.z);
        } else {
            gi = ssgi_gather(world_pos, n);
        }
    }
    if (probe.a > 0.0) {
        let f0 = spark_base_reflectance(base, m);
        rgb = rgb + probe.rgb * (vec3<f32>(1.0) - f0) * (1.0 - m) * base * probe.a;
    }
    // Screen-space GI: where bounce rays hit nearby surfaces, their light replaces that share of the sky's diffuse light.
    if (gi.a > 0.0) {
        let f0 = spark_base_reflectance(base, m);
        let sky_diffuse = select(ambient_light(n), ibl_diffuse(n) * frame.sky.z, frame.sky.z > 0.0 && frame.ibl.x > 0.0);
        rgb = rgb + (gi.rgb - sky_diffuse) * (vec3<f32>(1.0) - f0) * (1.0 - m) * base * gi.a;
    }
    // Screen-space reflection: what is on screen replaces the sky in the reflected light, where the trace hits.
    let mirrored = spark_reflection(n, v, r);
    let ssr = spark_seen_reflection(world_pos, n, mirrored, r);
    if (ssr.a > 0.0) {
        let n_dot_v = max(dot(n, v), 1e-4);
        let f0 = spark_base_reflectance(base, m);
        let ab = ibl_brdf(n_dot_v, r);
        let env = (f0 * ab.x + vec3<f32>(ab.y)) * (vec3<f32>(1.0) + f0 * (1.0 / max(ab.x + ab.y, 1e-3) - 1.0));
        let sky = probe_specular(world_pos, mirrored, r);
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
    if ((dot(n, sun_l) > 0.0 || object.subsurface.x > 0.0) && spark_shares_layer(u32(frame.sun_dir.w))) {
        let shade = sun_shadow(world_pos, n) * spark_sun_contact(world_pos, n, sun_l);
        let radiance = frame.sun_color.rgb * shade * spark_sun_in_water(world_pos);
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
        if (dist >= range || !spark_shares_layer(li.extra.x) || (li.params.w > 0.5 && spark_is_baked())) {
            continue;
        }
        let ldir = to_light / max(dist, 0.0001);
        let x = dist / range;
        let window = clamp(1.0 - x * x, 0.0, 1.0);
        if (li.color.w > 1.5) {
            let rect = spark_rect_light(li, world_pos, n);
            if (rect.amount <= 0.0) {
                continue;
            }
            let visibility = local_visibility(i, world_pos, n, rect.dir, dist, &contact_rays);
            let radiance = li.color.rgb * spark_lamp_picture(li, -ldir) * (window * window * visibility);
            let f0 = spark_base_reflectance(base, m);
            let sheen = sheen_direct(n, v, rect.dir, radiance * rect.amount, fabric);
            let tint = mix(vec3<f32>(1.0), object.subsurface_tint.rgb, clamp(object.subsurface.x, 0.0, 1.0));
            let diffuse = (vec3<f32>(1.0) - fresnel_schlick(max(dot(n, v), 1e-4), f0)) * (1.0 - m) * base * tint * rect.diffuse;
            let specular = spark_rect_specular(li, world_pos, n, v, rect.amount, f0, r);
            rgb = rgb + (diffuse + specular) * radiance * sheen.a + sheen.rgb;
            rgb = rgb + subsurface_transmission(n, v, rect.dir, radiance * rect.amount, base);
            if (object.coat.x > 0.0) {
                let coat = spark_rect_specular(li, world_pos, n, v, rect.amount, vec3<f32>(0.04), clamp(object.coat.y, 0.045, 1.0));
                coat_direct = coat_direct + coat * radiance * object.coat.x;
            }
            continue;
        }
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
        let radiance = li.color.rgb * spark_lamp_picture(li, -ldir) * (att * visibility);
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
    let ssr = spark_seen_reflection(world_pos, n, r, rough);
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
    let ray = world_pos - frame.camera_pos.xyz;
    return spark_under_water(distance_fog(local_fog(rgb, ray), world_pos), ray);
}

fn distance_fog(rgb: vec3<f32>, world_pos: vec3<f32>) -> vec3<f32> {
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
        let p = frame.camera_pos.xyz + dir * (len * t);
        lit = lit + sun_visible_at(p) * cloud_shadow(p);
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
    x: vec4<f32>,      // rows of the affine world -> box matrix
    y: vec4<f32>,
    z: vec4<f32>,
    color: vec4<f32>,  // linear rgb, a = coverage
    normal: vec4<f32>, // xyz = facing direction, w = image layer (-1 = none)
    layers: u32,       // render layers it marks
};

// The decal records follow the 512 lamp faces of six vectors each.
fn spark_decal(index: u32) -> Decal {
    let at = 3072u + index * 6u;
    return Decal(
        spark_records[at], spark_records[at + 1u], spark_records[at + 2u],
        spark_records[at + 3u], spark_records[at + 4u], u32(spark_records[at + 5u].x + 0.5),
    );
}

// Below this facing (cosine between the surface normal and the decal's), a surface gets no decal: it would smear.
const SPARK_DECAL_MIN_FACING: f32 = 0.2;
// Share of the box depth over which a decal fades at its front and back faces.
const SPARK_DECAL_DEPTH_FADE: f32 = 0.2;

// The base color with every decal whose box holds this point blended over it, oldest first.
fn apply_decals(world_pos: vec3<f32>, n: vec3<f32>, base: vec3<f32>) -> vec3<f32> {
    var rgb = base;
    let list = cluster_decal_range(world_pos);
    for (var k = 0u; k < list.y; k = k + 1u) {
        let d = spark_decal(clusters[list.x + k]);
        let point = vec4<f32>(world_pos, 1.0);
        let p = vec3<f32>(dot(d.x, point), dot(d.y, point), dot(d.z, point));
        if (any(abs(p) > vec3<f32>(0.5)) || !spark_shares_layer(d.layers)) {
            continue;
        }
        let facing = dot(n, d.normal.xyz);
        if (facing <= SPARK_DECAL_MIN_FACING) {
            continue;
        }
        var color = d.color;
        if (d.normal.w >= 0.0) {
            let uv = vec2<f32>(p.x + 0.5, 0.5 - p.y);
            color = color * textureSampleLevel(spark_images, spark_sky_sampler, uv, i32(d.normal.w + 0.5), 0.0);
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
        if (dist >= li.position.w || !spark_shares_layer(li.extra.x) || !any(li.color.rgb > vec3<f32>(0.0))) {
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
        case 12u, 13u: {
            // Clusters and their levels come in as vertex colors; everything else shows its own.
            let v = normalize(frame.camera_pos.xyz - world_pos);
            return spark_debug_data(spark_debug_color * (0.55 + 0.45 * abs(dot(v, n))));
        }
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
    let ssr = spark_seen_reflection(world_pos, n, r, roughness);
    let reflection = mix(sky, ssr.rgb, ssr.a);
    // The share of light the surface reflects rather than transmits (Fresnel): stronger at grazing angles.
    let facing = clamp(dot(n, v), 0.0, 1.0);
    var share = vec3<f32>(spark_schlick(facing, ior));
    if (object.film.x > 0.0) {
        let bare = pow((ior - 1.0) / (ior + 1.0), 2.0);
        share = mix(share, clamp(spark_film_reflectance(max(facing, 1e-4), vec3<f32>(bare)), vec3<f32>(0.0), vec3<f32>(1.0)), min(object.film.x, 1.0));
    }
    return mix(volume, reflection, share);
}

// ─── Terrain layers ────────────────────────────────────────────
// The four layers live in a 2x2 atlas bound as `base_texture`; `object.terrain` says how many are
// used, their max height and whether the splat / normal atlas are present. `object.data` holds the
// four metres-per-repeat values and `object.info.xy` is 1 / terrain size (centred: uv = xz / size + 0.5). The place of the
// terrain in the world sits in the unused last lanes of the normal matrix.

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
    return max(0.0, log2(max(footprint * frame.light_shadow.y, 1e-6)));
}

// Trilinear sample of one layer at a level we chose: a level's uv grid only lines up with its own
// texel centres, so each level gets its own coordinate instead of sharing the mip-0 one.
fn terrain_sample(tex: texture_2d<f32>, tile: u32, uv: vec2<f32>, lod: f32) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(tex));
    // The last level with a texel of its own for every layer: the one below mixes all four, used or not.
    let last = max(log2(dims.x) - 1.0, 0.0);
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

// What a surface is like at one pixel, all in linear values.
struct SparkSurface {
    color: vec4<f32>,
    normal: vec3<f32>,
    metallic: f32,
    roughness: f32,
    occlusion: f32,
    emissive: vec3<f32>,
}

// Light, decals, glass and fog for a surface a shader made up itself.
fn shade_surface(f: Fragment, s: SparkSurface) -> vec4<f32> {
    return spark_finish(f, s, spark_sheen_maps(f), true);
}

fn spark_finish(f: Fragment, s: SparkSurface, sheen_maps: vec4<f32>, pbr: bool) -> vec4<f32> {
    let n = s.normal;
    let metal = s.metallic;
    let rough = s.roughness;
    let occlusion = s.occlusion;
    var base = s.color;
    if (frame.light_count.y > 0u && base.a >= 0.999) {
        base = vec4<f32>(apply_decals(f.world_pos, n, base.rgb), base.a);
    }
    // The cutoff is per object (Material.alpha_cutoff; blended materials use 0.004).
    if (base.a < object.emissive.a) {
        discard;
    }
    if (spark_wants_surface) {
        spark_tell_surface(n, select(rough, 1.0, !pbr || object.info.z > 0.5));
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let debug = u32(frame.ibl.w + 0.5);
    let lighting_only = debug == 5u;
    if (debug != 0u && !lighting_only) {
        return vec4<f32>(debug_view(debug, f.world_pos, n, base.rgb, metal, rough), base.a);
    }
    // Share the expensive branches with the lighting view. FXC inlines the entire lighting
    // and screen-space reflection code at each call site, even when the view is disabled.
    var rgb = select(base.rgb, vec3<f32>(1.0), lighting_only);
    if (object.info.z < 0.5 || lighting_only) {
        if (pbr) {
            let albedo = select(base.rgb * occlusion, vec3<f32>(1.0), lighting_only);
            rgb = spark_pbr_lighting(f.world_pos, n, albedo, select(metal, 0.0, lighting_only), select(rough, 1.0, lighting_only), sheen_maps);
        } else {
            rgb = rgb * lighting(f.world_pos, n);
        }
    }
    if (lighting_only) {
        return vec4<f32>(rgb, base.a);
    }
    rgb = rgb + s.emissive;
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

fn default_fragment(input: Fragment) -> vec4<f32> {
    var f = input;
    var base_in: vec4<f32>;
    var n: vec3<f32>;
    // Taken before the relief moves the coordinates: it must not change which mip is read.
    let footprint = frame.light_shadow.y;
    let uv_dx = dpdx(f.uv) * footprint;
    let uv_dy = dpdy(f.uv) * footprint;
    let grad = vec4<f32>(uv_dx, uv_dy);
    var grad2 = grad;
    if (SPARK_UV_MAPS) {
        grad2 = vec4<f32>(dpdx(f.uv2), dpdy(f.uv2)) * footprint;
    }
    let pos_dx = dpdx(f.world_pos) * footprint;
    let pos_dy = dpdy(f.world_pos) * footprint;
    if (object.relief.x > 0.0) {
        let axes = spark_uv_frame(normalize(f.normal), pos_dx, pos_dy, uv_dx, uv_dy);
        f.uv = spark_parallax(f.uv, normalize(frame.camera_pos.xyz - f.world_pos), axes, uv_dx, uv_dy);
    }
    if (object.terrain.x > 0.5) {
        // The terrain mesh stores the unskirted surface height in uv.y (metres).
        let place = vec3<f32>(object.normal_matrix[0].w, object.normal_matrix[1].w, object.normal_matrix[2].w);
        let shade = terrain_shade(f.world_pos - place, f.uv.y, f.normal);
        base_in = vec4<f32>(shade.color, 1.0);
        n = shade.normal;
    } else {
        // Zero cutoff is opaque. Masked and blended materials use the full interpolated alpha.
        let tint = vec4<f32>(f.vertex_color.rgb, select(1.0, f.vertex_color.a, object.emissive.a > 0.0));
        base_in = object.color * textureSampleGrad(base_texture, base_sampler, f.uv, uv_dx, uv_dy) * tint;
        if (object.detail.y > 0.0) {
            // Middle gray (0.5 in the file, 0.214 linear) leaves the color as it is.
            let fine = textureSampleGrad(detail_texture, base_sampler, f.uv * object.detail.x, uv_dx * object.detail.x, uv_dy * object.detail.x);
            base_in = vec4<f32>(base_in.rgb * mix(vec3<f32>(1.0), fine.rgb / 0.21404, object.detail.y * fine.a), base_in.a);
        }
        let geometric = normalize(f.normal);
        n = geometric;
        let bump = spark_mapped(f, SPARK_MAP_NORMAL, grad, grad2);
        if (object.pbr.z >= 0.5 || object.relief.y != 0.0) {
            // The mesh's own tangents where it has them, else the ones the texture coordinates give.
            var axes = spark_uv_frame(geometric, pos_dx, pos_dy, bump.dx, bump.dy);
            // The green of a normal map points up the image, V down.
            axes.v = -axes.v;
            let axis = f.tangent.xyz - geometric * dot(f.tangent.xyz, geometric);
            if (abs(f.tangent.w) > 0.5 && dot(axis, axis) > 1e-20) {
                axes.u = normalize(axis);
                axes.v = cross(geometric, axes.u) * sign(f.tangent.w);
            }
            if (object.pbr.z >= 0.5 && dot(axes.u, axes.u) + dot(axes.v, axes.v) > 0.5) {
                var map = textureSampleGrad(normal_texture, base_sampler, bump.uv, bump.dx, bump.dy).xyz * 2.0 - 1.0;
                if ((u32(object.pbr.w + 0.5) & 4u) != 0u) {
                    map.z = sqrt(max(1.0 - dot(map.xy, map.xy), 0.0));
                }
                if (SPARK_UV_MAPS) {
                    map = vec3<f32>(map.xy * spark_uv_maps.info.x, map.z);
                }
                if (object.detail.z > 0.0) {
                    map = spark_detail_normal(map, f.uv, uv_dx, uv_dy);
                }
                n = normalize(axes.u * map.x + axes.v * map.y + geometric * map.z);
            }
            if (object.relief.y != 0.0) {
                let turn = object.relief.z;
                set_anisotropy(axes.u * cos(turn) + axes.v * sin(turn), object.relief.y);
            }
        }
    }
    let lit = spark_mapped(f, SPARK_MAP_EMISSIVE, grad, grad2);
    let glow = object.emissive.rgb * textureSampleGrad(emissive_texture, base_sampler, lit.uv, lit.dx, lit.dy).rgb;
    let sheen_maps = spark_sheen_maps(f);
    // A terrain chunk reuses the ORM slot for its splat weights, so it must not read them as occlusion / roughness /
    // metal.
    let metal_at = spark_mapped(f, SPARK_MAP_METALLIC_ROUGHNESS, grad, grad2);
    var orm_sample = textureSampleGrad(orm_texture, base_sampler, metal_at.uv, metal_at.dx, metal_at.dy).rgb;
    if (SPARK_UV_MAPS && spark_uv_maps.info.y > 0.5) {
        let shade_at = spark_mapped(f, SPARK_MAP_OCCLUSION, grad, grad2);
        orm_sample.r = textureSampleGrad(orm_texture, base_sampler, shade_at.uv, shade_at.dx, shade_at.dy).r;
    }
    let has_orm = object.terrain.x < 0.5 && (u32(object.pbr.w + 0.5) & 1u) == 1u;
    var metal = select(object.pbr.x, object.pbr.x * orm_sample.b, has_orm);
    var rough = select(object.pbr.y, object.pbr.y * orm_sample.g, has_orm);
    let occlusion = select(1.0, orm_sample.r, has_orm);
    let surface = SparkSurface(base_in, n, metal, rough, occlusion, glow);
    return spark_finish(f, surface, sheen_maps, object.info.w > 0.5);
}

// The vertex of a distant picture faces the camera; any other stays as it is.
fn spark_turned(v: VertexInput) -> VertexInput {
    var out = v;
    if (object.extra.w > 0.0) {
        let i = spark_impostor(v.position, v.uv, frame.camera_pos.xyz);
        out.position = i.position;
        out.normal = i.normal;
        out.tangent = vec4<f32>(i.tangent, 1.0);
        out.uv = i.uv;
    }
    return out;
}

// The vertex color for `debug_view`.
var<private> spark_debug_color: vec3<f32> = vec3<f32>(1.0);

// Loads the object of a pixel. While two levels of detail swap, each keeps its share of the pixels.
fn spark_begin(f: Fragment) {
    object = spark_objects[f.spark_instance & SPARK_SLOT];
    spark_light_uv = f.light_uv;
    spark_light_normal = normalize(f.normal);
    spark_debug_color = f.vertex_color.rgb;
    let fade = f.spark_instance >> 24u;
    if (fade != 0u) {
        let noise = fract(52.9829189 * fract(dot(floor(f.clip.xy), vec2<f32>(0.06711056, 0.00583715))));
        let share = f32(fade & 127u) / 127.0;
        if ((noise < share) == (fade >= 128u)) {
            discard;
        }
    }
}

@vertex
fn spark_vs(v: VertexInput, @builtin(vertex_index) spark_vertex: u32, @builtin(instance_index) spark_ii: u32) -> Fragment {
    return spark_vs_body(v, spark_ii, spark_vertex);
}

fn spark_vs_body(v: VertexInput, spark_ii: u32, spark_vertex: u32) -> Fragment {
    return spark_vs_loaded(v, spark_load_object(spark_ii, frame.camera_pos.xyz, true), spark_vertex);
}

// The same once `object` is loaded; `word` is what the load returned.
fn spark_vs_loaded(v: VertexInput, word: u32, spark_vertex: u32) -> Fragment {
    let bent = spark_bend(v.position, v.normal, v.tangent.xyz, spark_vertex);
    var posed = v;
    posed.position = bent.position;
    posed.normal = bent.normal;
    posed.tangent = vec4<f32>(bent.tangent, v.tangent.w);
    var f = SPARK_VERTEX(spark_turned(posed));
    // Also cover older vertex shaders that build a Fragment without calling default_vertex.
    f.vertex_color = vec4<f32>(v.color.rgb * spark_tint, v.color.a);
    f.uv2 = f.uv;
    f.light_uv = vec2<f32>(0.0);
    f.spark_instance = word;
    return f;
}

// Meshes with a second UV set, where something reads it.
@vertex
fn spark_uv2_vs(v: VertexInput, @builtin(vertex_index) spark_vertex: u32, @location(6) spark_uv2: vec2<f32>, @builtin(instance_index) spark_ii: u32) -> Fragment {
    var f = spark_vs_body(v, spark_ii, spark_vertex);
    f.uv2 = spark_uv2 * object.info.xy + spark_texture_offset();
    return f;
}

// Meshes with baked light: the second UV set (or the first again) and the place on the picture.
@vertex
fn spark_light_vs(v: VertexInput, @builtin(vertex_index) spark_vertex: u32, @location(6) spark_uv2: vec4<f32>, @builtin(instance_index) spark_ii: u32) -> Fragment {
    var f = spark_vs_body(v, spark_ii, spark_vertex);
    f.uv2 = spark_uv2.xy * object.info.xy + spark_texture_offset();
    f.light_uv = spark_uv2.zw;
    return f;
}

// The back face of a double-sided surface (leaves, flags, cloth) is lit from its own side: its normal is flipped.
fn spark_facing(f: Fragment, front: bool) -> Fragment {
    var g = f;
    // Leaves and grass (flag 128) let light through: both sides are lit alike, by the shape of the whole plant.
    if (!front && (u32(object.pbr.w + 0.5) & 128u) == 0u) {
        g.normal = -g.normal;
    }
    return g;
}

// The color of a surface, whichever shader it has.
fn spark_shade(f: Fragment) -> vec4<f32> {
    return SPARK_FRAGMENT(f);
}

@fragment
fn spark_fs(f: Fragment, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    spark_begin(f);
    return SPARK_FRAGMENT(spark_facing(f, front));
}

// Separate entry points keep diagnostic branches out of the lit shader and preserve vertex deformation.
@fragment
fn spark_wire_fs(f: Fragment) -> @location(0) vec4<f32> {
    return vec4<f32>(0.35, 0.85, 1.0, 1.0);
}

@fragment
fn spark_overdraw_fs(f: Fragment) -> @location(0) vec4<f32> {
    spark_begin(f);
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
    spark_begin(f);
    var o: SparkStableOut;
    o.depth = spark_plane_depth(f);
    o.color = SPARK_FRAGMENT(spark_facing(f, front));
    return o;
}

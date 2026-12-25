// The object a vertex belongs to. Shared by the surface shader and the shadow pass (crates/spark-render/src/uniforms.rs,
// `ObjectUniform`, field for field).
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
    subsurface_tint: vec4<f32>, // rgb of the light that scatters through, linear; a = texture offset, see `spark_texture_offset`
    terrain: vec4<f32>,         // layer count (0 = not terrain), max height, has splat, has normal atlas
    relief: vec4<f32>,          // depth of the height map (0 = none), anisotropy (-1..1), its rotation (radians), render layers
    detail: vec4<f32>,          // detail maps: tiling, strength of the color (0 = none), strength of the relief (0 = none), two-channel normals
    extra: vec4<f32>,           // sway of the wind along x and z per metre of height, its clock, views of an impostor (0 = none)
    film: vec4<f32>,            // thin film: amount (0 = none), thickness in nanometres, index of refraction; w = picture of a flat mirror + 1 (0 = none), plus 8 x the axis it faces along
    light: vec4<f32>,           // baked light: size of its picture (0 = none), page + left edge, upper edge
};

// One resident record per drawable object. `object` is the record used by this invocation.
@group(1) @binding(0) var<storage, read> spark_objects: array<Object>;
// CPU draw order or GPU-compacted slots per batch. Resolve the slot once per vertex and pass
// it flat to the fragment shader; the latter does not need a fourth storage binding.
@group(1) @binding(1) var<storage, read> spark_visible: array<u32>;
var<private> object: Object;
// Copies of one object (crates/spark-core/src/instances.rs). Copies of a cell lie side by side; `header` leads to one
// record per level of detail: position = (near, far, band), rotation = (object slot, where thinning begins), tint = where it
// ends. A crowd (crates/spark-core/src/crowd.rs) has the top bit of the slot set, `scale` = where its poses begin and
// `header` = where the bones of the vertices begin + 1; its copies keep a turn around Y and two poses in `rotation`.
// An instance_index with the top bit set addresses this list directly: bits 29-30 = level, the rest = place.
struct SparkInstance {
    position: vec3<f32>,
    scale: f32,
    rotation: vec2<u32>,
    tint: u32,
    header: u32,
};
@group(1) @binding(2) var<storage, read> spark_instances: array<SparkInstance>;
var<private> spark_tint: vec3<f32> = vec3<f32>(1.0);

const SPARK_SLOT: u32 = 0xffffffu;
// The two poses of a copy and the way between them, first pose, bones of the vertices + 1 (0 = nothing bends).
var<private> spark_pose: vec3<u32> = vec3<u32>(0u);

// Loads `object` for a drawn instance. The result is the object slot with the cross-fade of its level of detail in the
// top byte: 0 = none, else the share 0..127, plus 128 when it fades out. `eye` is only used with `by_distance`.
fn spark_load_object(index: u32, eye: vec3<f32>, by_distance: bool) -> u32 {
    if ((index & 0x80000000u) == 0u) {
        let word = spark_visible[index];
        object = spark_objects[word & SPARK_SLOT];
        return word;
    }
    let i = spark_instances[index & 0x1fffffffu];
    let h = spark_instances[i.header + ((index >> 29u) & 3u)];
    var word = h.rotation.x & 0x7fffffffu;
    object = spark_objects[word];
    let c = unpack4x8unorm(i.tint);
    spark_tint = c.rgb * c.rgb;
    var size = i.scale;
    if (by_distance) {
        let d = distance((object.model * vec4<f32>(i.position, 1.0)).xyz, eye);
        // Copies vanish one by one by their place in the cell, each shrinking over the last tenth.
        let share = 1.0 - smoothstep(bitcast<f32>(h.rotation.y), bitcast<f32>(h.tint), d);
        size = size * clamp((share * 1.1 - c.a) * 10.0, 0.0, 1.0);
        let near = h.position.x;
        let far = h.position.y;
        let band = h.position.z;
        if (d < near || d >= far * (1.0 + band)) {
            size = 0.0;
        } else if (d >= far) {
            word = word | ((128u + u32(127.0 * (d - far) / (far * band))) << 24u);
        } else if (d < near * (1.0 + band)) {
            word = word | (u32(1.0 + 126.0 * (d - near) / (near * band)) << 24u);
        }
    }
    var q = vec4<f32>(unpack2x16snorm(i.rotation.x), unpack2x16snorm(i.rotation.y));
    if ((h.rotation.x & 0x80000000u) != 0u) {
        q = vec4<f32>(0.0, q.x, 0.0, q.y);
        spark_pose = vec3<u32>(i.rotation.y, u32(h.scale), h.header);
    }
    let q2 = q.xyz * 2.0;
    let r = mat3x3<f32>(
        vec3<f32>(1.0 - q.y * q2.y - q.z * q2.z, q.x * q2.y + q.w * q2.z, q.x * q2.z - q.w * q2.y),
        vec3<f32>(q.x * q2.y - q.w * q2.z, 1.0 - q.x * q2.x - q.z * q2.z, q.y * q2.z + q.w * q2.x),
        vec3<f32>(q.x * q2.z + q.w * q2.y, q.y * q2.z - q.w * q2.x, 1.0 - q.x * q2.x - q.y * q2.y),
    );
    let n = object.normal_matrix;
    let turned = mat3x3<f32>(n[0].xyz, n[1].xyz, n[2].xyz) * r;
    object.model = object.model * mat4x4<f32>(
        vec4<f32>(r[0] * size, 0.0), vec4<f32>(r[1] * size, 0.0), vec4<f32>(r[2] * size, 0.0), vec4<f32>(i.position, 1.0),
    );
    object.normal_matrix = mat4x4<f32>(vec4<f32>(turned[0], n[0].w), vec4<f32>(turned[1], n[1].w), vec4<f32>(turned[2], n[2].w), n[3]);
    return word;
}

struct SparkBent {
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec3<f32>,
};

fn spark_rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

// A vertex of a crowd in the pose of its copy. Call after `spark_load_object`.
fn spark_bend(position: vec3<f32>, normal: vec3<f32>, tangent: vec3<f32>, vertex: u32) -> SparkBent {
    var out = SparkBent(position, normal, tangent);
    if (spark_pose.z == 0u) {
        return out;
    }
    let pair = spark_instances[spark_pose.z - 1u + vertex / 2u];
    let two = select(pair.rotation, vec2<u32>(pair.tint, pair.header), (vertex & 1u) == 1u);
    let bones = spark_instances[spark_pose.y].header;
    let first = spark_pose.y + 1u + (spark_pose.x & 0xfffu) * bones;
    let second = spark_pose.y + 1u + ((spark_pose.x >> 12u) & 0xfffu) * bones;
    let k = f32(spark_pose.x >> 24u) / 255.0;
    var total = 0.0;
    out = SparkBent(vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0));
    for (var i = 0u; i < 4u; i++) {
        let weight = f32((two.y >> (i * 8u)) & 0xffu);
        if (weight == 0.0) {
            continue;
        }
        let bone = (two.x >> (i * 8u)) & 0xffu;
        let a = spark_instances[first + bone];
        let b = spark_instances[second + bone];
        let qa = vec4<f32>(unpack2x16snorm(a.rotation.x), unpack2x16snorm(a.rotation.y));
        let qb = vec4<f32>(unpack2x16snorm(b.rotation.x), unpack2x16snorm(b.rotation.y));
        let q = normalize(mix(qa, select(-qb, qb, dot(qa, qb) >= 0.0), k));
        out.position += weight * (spark_rotate(q, position * mix(a.scale, b.scale, k)) + mix(a.position, b.position, k));
        out.normal += weight * spark_rotate(q, normal);
        out.tangent += weight * spark_rotate(q, tangent);
        total += weight;
    }
    out.position /= max(total, 1.0);
    return out;
}

// Where the wind pushes a point: plants bend from their root, a wave of gusts running over the field.
fn spark_sway(world: vec3<f32>) -> vec3<f32> {
    let wind = object.extra.xy;
    let force = length(wind);
    let root = object.model[3].xyz;
    let height = world.y - root.y;
    if (force <= 0.0 || height <= 0.0) {
        return world;
    }
    let t = object.extra.z;
    // Whole waves in 1024 m, a step of the world's origin: the field does not twitch when the origin moves.
    let step = 6.2831853 / 1024.0;
    let slow = dot(root.xz, vec2<f32>(34.0, 28.0) * step);
    let fast = dot(root.xz, vec2<f32>(79.0, 64.0) * step) - dot(world.xz, vec2<f32>(277.0, 212.0) * step);
    let gust = 0.6 + 0.4 * sin(t * 1.3 - slow) + 0.15 * sin(t * 3.7 - fast);
    let bend = height * clamp(force * gust, -0.8, 0.8);
    let side = wind / force * bend;
    return world + vec3<f32>(side.x, -bend * bend / (2.0 * height), side.y);
}

struct SparkImpostor {
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec3<f32>,
    uv: vec2<f32>,
};

// A flat picture of a distant object that turns to `eye` around its own upright axis and shows the closest view.
fn spark_impostor(position: vec3<f32>, uv: vec2<f32>, eye: vec3<f32>) -> SparkImpostor {
    let to = eye - object.model[3].xyz;
    let local = vec2<f32>(dot(object.model[0].xyz, to), dot(object.model[2].xyz, to));
    let dir = local / max(length(local), 1e-6);
    let views = object.extra.w;
    let turn = atan2(dir.x, dir.y) / 6.2831853;
    let view = floor(fract(turn + 1.0 + 0.5 / views) * views);
    let right = vec3<f32>(dir.y, 0.0, -dir.x);
    return SparkImpostor(
        right * position.x + vec3<f32>(0.0, position.y, 0.0), vec3<f32>(dir.x, 0.0, dir.y), right, vec2<f32>((uv.x + view) / views, uv.y),
    );
}

// Places all strands of an object: on the skin as it is drawn now, along the guides that were simulated, kept out of
// the body. One invocation makes one strand. See crates/spark-render/src/hair.rs and spark-core/src/hair/grow.rs.

struct HairPlace {
    model: mat4x4<f32>,
    normals: mat4x4<f32>,
    turn: mat4x4<f32>,       // the turn of `model` alone
    info: vec4<f32>,         // x = size now against the size they were grown at, y = seconds, z = stiffness, w = distance kept to the body
    push: vec4<f32>,         // what bends short hair, as a share of its weight
    wind: vec4<f32>,
    origin: vec4<f32>,       // where the origin of the world was moved to
    counts: vec4<u32>,       // x = strands, y = points of each, z = guides, w = colliders
    colliders: array<array<vec4<f32>, 2>, 24>, // end and radius, other end and 1 for a part of the body (in the space of the object)
};

struct HairRoot {
    triangle: vec3<u32>,
    tint: u32,
    bary: vec2<f32>,
    length: f32,
    reach: f32,
    guides: vec3<u32>,
    seed: u32,
    weights: vec3<f32>,
    width: f32,
};

@group(0) @binding(0) var<uniform> place: HairPlace;
@group(0) @binding(1) var<storage, read> roots: array<HairRoot>;
@group(0) @binding(2) var<storage, read> shape: array<vec4<f32>>;
// The mesh of the engine: 16 numbers for a vertex, its position and normal first.
@group(0) @binding(3) var<storage, read> skin: array<f32>;
// Place and turn of every point of every guide, in the space of the object.
@group(0) @binding(4) var<storage, read> guides: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read_write> points: array<vec4<f32>>;

fn unit(v: vec3<f32>, other: vec3<f32>) -> vec3<f32> {
    let l = length(v);
    return select(other, v / max(l, 1e-20), l > 1e-12);
}

fn turned(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

fn skin_at(i: u32) -> vec3<f32> {
    let at = i * 16u;
    return (place.model * vec4<f32>(skin[at], skin[at + 1u], skin[at + 2u], 1.0)).xyz;
}

fn skin_normal(i: u32) -> vec3<f32> {
    let at = i * 16u + 3u;
    return (place.normals * vec4<f32>(skin[at], skin[at + 1u], skin[at + 2u], 0.0)).xyz;
}

fn away(p: vec3<f32>, a: vec3<f32>, b: vec3<f32>) -> vec3<f32> {
    let ab = b - a;
    return p - a - ab * clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-12), 0.0, 1.0);
}

// Out of the body.
fn outside(point: vec3<f32>, root: vec3<f32>) -> vec3<f32> {
    var p = point;
    for (var i = 0u; i < place.counts.w; i = i + 1u) {
        let c = place.colliders[i];
        let a = (place.model * vec4<f32>(c[0].xyz, 1.0)).xyz;
        let b = (place.model * vec4<f32>(c[1].xyz, 1.0)).xyz;
        let gap = away(p, a, b);
        let gone = length(gap);
        var radius = c[0].w;
        if (gone >= radius * 1.5 + place.info.w) {
            continue;
        }
        if (c[1].w > 0.0) {
            // `skin_radius` in sim.rs.
            let near = length(away(root, a, b));
            let wide = near / max(radius, 1e-6);
            radius = select(radius * max(1.45 - (wide - 1.45) * 0.8, 1.0), near, wide <= 1.45);
        }
        radius += place.info.w;
        if (gone < radius) {
            p += unit(gap, vec3<f32>(0.0, 1.0, 0.0)) * (radius - gone);
        }
    }
    return p;
}

fn guide_point(guide: u32, at: f32, count: u32) -> vec3<f32> {
    let k = min(u32(at), count - 2u);
    let first = (guide * count + k) * 2u;
    return mix(guides[first].xyz, guides[first + 2u].xyz, at - f32(k));
}

@compute @workgroup_size(64)
fn hair_pose(@builtin(global_invocation_id) id: vec3<u32>) {
    let strand = id.x;
    if (strand >= place.counts.x) {
        return;
    }
    let r = roots[strand];
    let count = place.counts.y;
    let first = strand * count;
    let last = f32(count - 1u);
    let size = place.info.x;
    let turn = mat3x3<f32>(place.turn[0].xyz, place.turn[1].xyz, place.turn[2].xyz);
    var axes = turn;
    var root = place.model[3].xyz + turn * (shape[first].xyz * size);
    let loose = r.triangle.x == 0xffffffffu;
    if (!loose) {
        let w = vec3<f32>(1.0 - r.bary.x - r.bary.y, r.bary);
        let a = skin_at(r.triangle.x);
        let b = skin_at(r.triangle.y);
        let c = skin_at(r.triangle.z);
        root = a * w.x + b * w.y + c * w.z;
        // The same axes as `surface` in hair.rs.
        let face = unit(cross(b - a, c - a), vec3<f32>(0.0, 1.0, 0.0));
        let na = unit(skin_normal(r.triangle.x), face);
        let nb = unit(skin_normal(r.triangle.y), face);
        let nc = unit(skin_normal(r.triangle.z), face);
        let normal = unit(na * w.x + nb * w.y + nc * w.z, face);
        let edge = b - a;
        let along = unit(edge - normal * dot(edge, normal), vec3<f32>(1.0, 0.0, 0.0));
        axes = mat3x3<f32>(along, normal, cross(along, normal));
    }
    points[first] = vec4<f32>(root, 1.0);
    if (place.counts.z == 0u) {
        let at = root - place.origin.xyz;
        let time = place.info.y;
        let own = f32(r.seed & 1023u) / 1023.0;
        var push = place.push.xyz;
        if (dot(place.wind.xyz, place.wind.xyz) > 0.0) {
            let fast = at.x * 1.7 + at.y * 2.3 + at.z * 1.3;
            let gust = 0.6 + 0.4 * sin(time * 1.3 - at.x * 0.21 - at.z * 0.17) + 0.25 * sin(time * 3.7 - fast) + 0.3 * sin(time * 9.1 - fast * 6.0 + own * 2.0);
            push += place.wind.xyz * gust;
        }
        // A wire does not bend, a down feather lies down.
        let soft = (1.0 - place.info.z) * (1.0 - place.info.z) * 1.6;
        let out = select(vec3<f32>(0.0), axes[1], !loose);
        var p = root;
        var before = select(shape[first].xyz, vec3<f32>(0.0), loose);
        for (var k = 1u; k < count; k = k + 1u) {
            let rest = shape[first + k].xyz;
            let piece = axes * (rest - before) * size;
            before = rest;
            let long = length(piece);
            var way = unit(piece, axes[1]) + push * (soft * (0.35 + 0.65 * f32(k) / last));
            // Not into the skin.
            way += out * max(0.06 - dot(way, out), 0.0);
            p = outside(p + unit(way, axes[1]) * long, root);
            points[first + k] = vec4<f32>(p, 1.0);
        }
        return;
    }
    for (var k = 1u; k < count; k = k + 1u) {
        let at = f32(k) * r.reach;
        let near = min(u32(at + 0.5), count - 1u);
        let own = shape[first + k].xyz * size;
        var way = vec3<f32>(0.0);
        for (var g = 0u; g < 3u; g = g + 1u) {
            let guide = r.guides[g];
            let base = guides[guide * count * 2u].xyz;
            let moved = place.model * vec4<f32>(guide_point(guide, at, count) - base, 0.0);
            way += (moved.xyz + turn * turned(guides[(guide * count + near) * 2u + 1u], own)) * r.weights[g];
        }
        points[first + k] = vec4<f32>(outside(root + way, root), 1.0);
    }
}

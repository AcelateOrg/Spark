// Strands of hair as triangles a ray can hit (crates/spark-render/src/raytrace/coats.rs). A strand on the screen turns
// to the eye; here every one is a flat ribbon with a turn of its own, so that a coat looks alike from all sides. The
// vertices are laid out like those of every mesh.

struct Coat {
    color: vec4<f32>,    // rgb = root, w = how different the strands are
    tip: vec4<f32>,      // rgb = tip, w = width of the tip
    counts: vec4<u32>,   // strands, points of each, points to a piece, pieces
    place: vec4<u32>,    // first word of the vertices, of the indices
    width: vec4<f32>,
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

@group(0) @binding(0) var<uniform> coat: Coat;
@group(0) @binding(1) var<storage, read> points: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> roots: array<HairRoot>;
@group(0) @binding(3) var<storage, read_write> geometry: array<u32>;

fn put3(at: u32, v: vec3<f32>) {
    let b = bitcast<vec3<u32>>(v);
    geometry[at] = b.x;
    geometry[at + 1u] = b.y;
    geometry[at + 2u] = b.z;
}

fn unit(v: vec3<f32>, other: vec3<f32>) -> vec3<f32> {
    let l = length(v);
    return select(other, v / max(l, 1e-20), l > 1e-12);
}

@compute @workgroup_size(64)
fn coat_mesh(@builtin(global_invocation_id) id: vec3<u32>) {
    let strand = id.x;
    if (strand >= coat.counts.x) {
        return;
    }
    let r = roots[strand];
    let last = coat.counts.y - 1u;
    let first = strand * coat.counts.y;
    let pieces = coat.counts.w;
    let own = first_vertex(strand);
    let tint = unpack4x8unorm(r.tint);
    let plain = tint.rgb * (tint.rgb * (tint.rgb * 0.305306011 + 0.682171111) + 0.012522878);
    let varied = 1.0 + coat.color.w * (tint.a * 2.0 - 1.0);
    let turn = f32(r.seed & 1023u) * 0.00613592;
    let whole = unit(points[first + last].xyz - points[first].xyz, vec3<f32>(0.0, 1.0, 0.0));
    let helper = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(whole.x) > 0.8);
    let u = normalize(cross(whole, helper));
    let v = cross(whole, u);
    let side = u * cos(turn) + v * sin(turn);
    for (var i = 0u; i <= pieces; i = i + 1u) {
        let k = min(i * coat.counts.z, last);
        let p = points[first + k].xyz;
        let a = points[first + max(k, coat.counts.z) - coat.counts.z].xyz;
        let b = points[first + min(k + coat.counts.z, last)].xyz;
        let tangent = unit(b - a, whole);
        let across = unit(side - tangent * dot(side, tangent), u);
        let along = f32(k) / f32(last);
        let half = 0.5 * coat.width.x * r.width * mix(1.0, coat.tip.w, along * along);
        let color = mix(coat.color.rgb, coat.tip.rgb, along) * plain * varied;
        let normal = cross(tangent, across);
        for (var edge = 0u; edge < 2u; edge = edge + 1u) {
            let at = coat.place.x + (own + i * 2u + edge) * 16u;
            let way = f32(edge) * 2.0 - 1.0;
            put3(at, p + across * (half * way));
            // Rounded, as a strand is.
            put3(at + 3u, normalize(normal + across * (way * 0.6)));
            geometry[at + 6u] = bitcast<u32>(along);
            geometry[at + 7u] = 0u;
            put3(at + 12u, color);
            geometry[at + 15u] = 0x3f800000u;
        }
    }
    for (var i = 0u; i < pieces; i = i + 1u) {
        let at = coat.place.y + (strand * pieces + i) * 6u;
        let c = own + i * 2u;
        geometry[at] = c;
        geometry[at + 1u] = c + 1u;
        geometry[at + 2u] = c + 2u;
        geometry[at + 3u] = c + 1u;
        geometry[at + 4u] = c + 3u;
        geometry[at + 5u] = c + 2u;
    }
}

fn first_vertex(strand: u32) -> u32 {
    return strand * (coat.counts.w + 1u) * 2u;
}

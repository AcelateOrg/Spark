// ─── Strands of hair (crates/spark-render/src/hair.rs) ───
// Every strand is an instance and a strip of triangles without a vertex buffer: two vertices for each of its points,
// pushed apart across the view. A strand thinner than a pixel is drawn a pixel wide and covers only its share of it.

struct HairView {
    clip: mat4x4<f32>,      // world -> clip space of this picture
    eye: vec4<f32>,         // xyz = the eye (w = 1) or the way to it (w = 0)
    lens: vec4<f32>,        // x = size of a pixel at a distance of 1, y = width of the strands (they get wider as they get fewer), z = narrowest strand in pixels, w = seconds
    color: vec4<f32>,       // rgb = root, w = how different the strands are
    tip: vec4<f32>,         // rgb = tip, w = width of the tip
    scatter: vec4<f32>,     // rgb = light through the strands, w = strength of the highlight
    shade: vec4<f32>,       // x = roughness, y = shift (radians), z = own shadow, w = samples of a pixel
    counts: vec4<u32>,      // x = points of a strand, y = points per step, z = render layers, w = number for the noise (0 = it stands still)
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

@group(HAIR_GROUP) @binding(0) var<uniform> hair: HairView;
@group(HAIR_GROUP) @binding(1) var<storage, read> hair_points: array<vec4<f32>>;
@group(HAIR_GROUP) @binding(2) var<storage, read> hair_before: array<vec4<f32>>;
@group(HAIR_GROUP) @binding(3) var<storage, read> hair_roots: array<HairRoot>;

struct HairEdge {
    world: vec3<f32>,
    aside: vec3<f32>,    // from the middle of the strand
    tangent: vec3<f32>,
    along: f32,
    cover: f32,
    point: u32,
};

fn hair_edge(vertex: u32, strand: u32) -> HairEdge {
    let last = hair.counts.x - 1u;
    let step = hair.counts.y;
    let first = strand * hair.counts.x;
    let k = min((vertex / 2u) * step, last);
    let p = hair_points[first + k].xyz;
    let a = hair_points[first + max(k, step) - step].xyz;
    let b = hair_points[first + min(k + step, last)].xyz;
    let way = b - a;
    let tangent = way / max(length(way), 1e-9);
    let to_eye = select(hair.eye.xyz, hair.eye.xyz - p, hair.eye.w > 0.5);
    let side = cross(tangent, to_eye);
    let across = side / max(length(side), 1e-9);
    let along = f32(k) / f32(last);
    let real = 0.5 * hair.lens.y * hair_roots[strand].width * mix(1.0, hair.tip.w, along * along);
    let distance = max((hair.clip * vec4<f32>(p, 1.0)).w, 1e-4);
    let least = 0.5 * hair.lens.x * hair.lens.z * distance;
    let half = max(real, least);
    let aside = across * (half * (f32(vertex & 1u) * 2.0 - 1.0));
    return HairEdge(p + aside, aside, tangent, along, clamp(real / max(least, 1e-9), 0.0, 1.0), first + k);
}

// ─── The rays of a frame (crates/spark-render/src/raytrace) ───
// The frame block, the lamps and the sky of the prelude are the ones of the surfaces (group 0).

struct Trace {
    size: vec4<f32>,     // size of the traced image, scene pixels for each of its pixels, number that changes every frame
    reach: vec4<f32>,    // rays (m), tangent of half the sun, radius of a lamp (m), ambient occlusion (m)
    amount: vec4<f32>,   // reflections, ambient occlusion, bounced light, lamps in `ray_lamps`
    view: vec4<f32>,     // size of a scene pixel at 1 m, 1 for an orthographic camera
    lamps: array<vec4<u32>, 2>, // light index + 1 of each traced lamp
};

// What a ray finds: an object, or a tinted copy of one. Matches `Thing` in raytrace/scene.rs.
struct Thing {
    color: vec4<f32>,
    glow: vec4<f32>,     // rgb, alpha below which there is a hole
    uv: vec4<f32>,       // tiling, offset
    surface: vec4<f32>,  // metallic, roughness, how far the true surface can be from these triangles (m), light lost in a metre of hair
    info: vec4<u32>,     // first word of the vertices, of the indices, pictures (10 bits each), flags and from bit 8 the sharpness of the pictures
};

@group(1) @binding(0) var<uniform> trace: Trace;
@group(1) @binding(1) var seen_depth: texture_depth_2d;
@group(1) @binding(2) var seen_surface: texture_2d<f32>;
@group(1) @binding(3) var solid_scene: acceleration_structure;
@group(1) @binding(4) var<storage, read> geometry: array<u32>;
@group(1) @binding(5) var<storage, read> things: array<Thing>;
@group(1) @binding(6) var<storage, read> ray_lamps: array<Light>;
@group(1) @binding(7) var picture_sampler: sampler;
@group(2) @binding(0) var pictures: binding_array<texture_2d<f32>, SPARK_PICTURES>;

const SEEN: u32 = 1u;
const SHADES_SUN: u32 = 2u;
const SHADES_LAMPS: u32 = 4u;
// Hair that is seen. It is not in the way of the light from all around: a coat lets that through.
const SEEN_HAIR: u32 = 8u;

const UNLIT: u32 = 1u;
const RAW_ORM: u32 = 2u;
const STRANDS: u32 = 4u;

const TAU: f32 = 6.2831853;
const VERTEX_WORDS: u32 = 16u;
// Rougher surfaces than this show only the blurred surroundings.
const ROUGHEST: f32 = 0.75;
const BRIGHTEST: f32 = 24.0;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

struct Start {
    known: bool,
    pixel: vec2<u32>,
    p: vec3<f32>,     // already a little off the surface
    n: vec3<f32>,
    to_eye: vec3<f32>,
    roughness: f32,
    depth: f32,
};

fn start(clip: vec4<f32>) -> Start {
    var s: Start;
    s.pixel = vec2<u32>(clip.xy);
    let size = vec2<i32>(textureDimensions(seen_depth));
    let full = min(vec2<i32>(s.pixel) * i32(trace.size.z), size - 1);
    let raw = textureLoad(seen_depth, full, 0);
    let surface = textureLoad(seen_surface, full, 0);
    if (raw <= 0.0 || dot(surface.xyz, surface.xyz) < 0.25) {
        return s;
    }
    let uv = (vec2<f32>(full) + 0.5) / vec2<f32>(size);
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let at = frame.inv_view_proj * vec4<f32>(ndc, raw, 1.0);
    let p = at.xyz / at.w;
    s.depth = -(frame.view * vec4<f32>(p, 1.0)).z;
    if (s.depth >= trace.reach.x) {
        return s;
    }
    s.known = true;
    s.n = normalize(surface.xyz);
    s.to_eye = normalize(frame.camera_pos.xyz - p);
    if (trace.view.y > 0.5) {
        s.to_eye = vec3<f32>(frame.view[0].z, frame.view[1].z, frame.view[2].z);
    }
    s.p = p + s.n * (0.004 + 0.001 * s.depth);
    s.roughness = surface.w;
    return s;
}

// Two numbers 0..1 of a pixel. Over the frames they fill the square evenly, which settles faster than plain noise.
fn random(pixel: vec2<u32>, salt: u32) -> vec2<f32> {
    let start = vec2<f32>(spark_hash3u(pixel.x, pixel.y, salt), spark_hash3u(pixel.y, pixel.x, salt + 77u));
    return fract(start + trace.size.w * vec2<f32>(0.7548776662, 0.5698402910));
}

fn basis(n: vec3<f32>) -> mat3x3<f32> {
    let s = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    return mat3x3<f32>(vec3<f32>(1.0 + s * n.x * n.x * a, s * b, -s * n.x), vec3<f32>(b, s + n.y * n.y * a, -n.y), n);
}

fn around(n: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let r = sqrt(u.x);
    return normalize(basis(n) * vec3<f32>(r * cos(TAU * u.y), r * sin(TAU * u.y), sqrt(max(1.0 - u.x, 0.0)) + 1e-4));
}

fn word3(at: u32) -> vec3<f32> {
    return bitcast<vec3<f32>>(vec3<u32>(geometry[at], geometry[at + 1u], geometry[at + 2u]));
}

fn word2(at: u32) -> vec2<f32> {
    return bitcast<vec2<f32>>(vec2<u32>(geometry[at], geometry[at + 1u]));
}

fn corners(thing: Thing, triangle: u32) -> vec3<u32> {
    let at = thing.info.y + triangle * 3u;
    return thing.info.x + vec3<u32>(geometry[at], geometry[at + 1u], geometry[at + 2u]) * VERTEX_WORDS;
}

// Whether a triangle is there at this place: it can have holes, or stand in for the very surface the ray starts from.
fn is_solid(hit: RayIntersection, dir: vec3<f32>) -> bool {
    let thing = things[hit.instance_custom_data];
    let c = corners(thing, hit.primitive_index);
    if (thing.surface.z > 0.0) {
        let to_world = mat3x3<f32>(hit.object_to_world[0], hit.object_to_world[1], hit.object_to_world[2]);
        let a = word3(c.x);
        let across = cross(to_world * (word3(c.y) - a), to_world * (word3(c.z) - a));
        if (hit.t * abs(dot(across, dir)) < thing.surface.z * length(across)) {
            return false;
        }
    }
    if (thing.glow.a <= 0.0) {
        return true;
    }
    let bary = hit.barycentrics;
    let w = vec3<f32>(1.0 - bary.x - bary.y, bary);
    let uv = word2(c.x + 6u) * w.x + word2(c.y + 6u) * w.y + word2(c.z + 6u) * w.z;
    let own = bitcast<f32>(geometry[c.x + 15u]) * w.x + bitcast<f32>(geometry[c.y + 15u]) * w.y + bitcast<f32>(geometry[c.z + 15u]) * w.z;
    let picture = thing.info.z & 1023u;
    // A middle level: a sharp one flickers, a small one closes the holes.
    let alpha = textureSampleLevel(pictures[picture], picture_sampler, uv * thing.uv.xy + thing.uv.zw, 1.0).a;
    return alpha * own * thing.color.a >= thing.glow.a;
}

fn is_blocked(start: vec3<f32>, dir: vec3<f32>, far: f32, mask: u32) -> bool {
    var rq: ray_query;
    rayQueryInitialize(&rq, solid_scene, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT, mask, 0.0, far, start, dir));
    while (rayQueryProceed(&rq)) {
        let c = rayQueryGetCandidateIntersection(&rq);
        if (c.kind == RAY_QUERY_INTERSECTION_TRIANGLE && is_solid(c, dir)) {
            rayQueryConfirmIntersection(&rq);
        }
    }
    return rayQueryGetCommittedIntersection(&rq).kind != RAY_QUERY_INTERSECTION_NONE;
}

struct Found {
    hit: bool,
    t: f32,
    light: vec3<f32>,
};

// The level of a picture that fits the ray. `bits` = how sharp it is, a quarter of a level each (`sharpness` in raytrace/scene.rs):
// asking the picture itself for its size costs more, and the software device of Windows breaks on it.
fn picture_level(bits: u32, uv_area: f32, area: f32, width: f32, slant: f32) -> f32 {
    let detail = f32(bits & 63u) * 0.25;
    return clamp(detail + 0.5 * log2(max(uv_area / max(area, 1e-10), 1e-10)) + log2(max(width / max(slant, 0.1), 1e-6)), 0.0, 14.0);
}

// The lamps of a place no pixel knows. One of them, chosen by its brightness, gets a ray and stands for all.
fn lamp_light(p: vec3<f32>, n: vec3<f32>, pick: f32) -> vec3<f32> {
    var total = 0.0;
    var chosen = vec3<f32>(0.0);
    var chosen_weight = 0.0;
    var toward = vec4<f32>(0.0);
    var shaded = false;
    var u = pick;
    let count = u32(trace.amount.w);
    for (var i = 0u; i < count; i = i + 1u) {
        let li = ray_lamps[i];
        let to = li.position.xyz - p;
        let dist = length(to);
        let range = li.position.w;
        if (dist >= range) {
            continue;
        }
        let l = to / max(dist, 1e-4);
        let x = dist / range;
        let window = clamp(1.0 - x * x, 0.0, 1.0);
        var att = window * window;
        let facing = dot(-l, li.direction.xyz);
        if (li.color.w > 1.5) {
            let area = 4.0 * li.right.w * bitcast<f32>(li.extra.w);
            att = att * clamp(area * max(facing, 0.0) / (0.5 * TAU * dist * dist + area), 0.0, 1.0);
        } else {
            att = att / (1.0 + 4.0 * x * x);
            if (li.color.w > 0.5) {
                att = att * smoothstep(li.direction.w, li.params.x, facing);
            }
        }
        let light = li.color.rgb * (att * max(dot(n, l), 0.0));
        let weight = max(light.r, max(light.g, light.b));
        if (weight <= 0.0) {
            continue;
        }
        total = total + weight;
        let share = weight / total;
        if (u < share) {
            u = u / share;
            chosen = light;
            chosen_weight = weight;
            toward = vec4<f32>(l, dist);
            shaded = li.params.y > 0.5;
        } else {
            u = (u - share) / max(1.0 - share, 1e-6);
        }
    }
    if (chosen_weight <= 0.0 || (shaded && is_blocked(p, toward.xyz, max(toward.w - 0.05, 0.0), SHADES_LAMPS))) {
        return vec3<f32>(0.0);
    }
    return chosen * (total / chosen_weight);
}

// Light on a strand of hair, much as `hair_shade` has it without the highlight. `along` = the strand, `lost` = light lost in a
// metre of hair, `through` = the light that comes through it, `tip` = 0 at the root, 1 at the tip.
fn strand_light(
    at: vec3<f32>, dir: vec3<f32>, along: vec3<f32>, tip: f32, base: vec3<f32>, through: vec3<f32>, lost: f32, luck: vec4<f32>,
) -> vec3<f32> {
    // A coat darkens with its depth, and strands are too thin and too many to block a single ray fairly: the ray starts as
    // far ahead as light gets on its way through the hair.
    let ahead = min(-log(max(1.0 - luck.w, 1e-6)) / max(lost, 1e-3), 0.5) + 0.004;
    let side = normalize(-dir + along * dot(dir, along) + vec3<f32>(1e-5));
    let soft = through * sqrt(clamp(base, vec3<f32>(0.0), vec3<f32>(1.0)));
    var light = lamp_light(at - dir * ahead, side, luck.x) * 0.5 * soft;
    let to_sun = normalize(-frame.sun_dir.xyz);
    let wrapped = 0.25 * (1.0 + dot(side, to_sun));
    if (max(frame.sun_color.r, max(frame.sun_color.g, frame.sun_color.b)) > 0.0
        && (frame.shadow.x < 0.5 || !is_blocked(at + to_sun * ahead, to_sun, trace.reach.x, SHADES_SUN))) {
        light = light + frame.sun_color.rgb * cloud_shadow(at) * wrapped * soft;
    }
    let ask = around(side, luck.yz);
    var open = 1.0;
    if (frame.sky.z > 0.0 && is_blocked(at + ask * 0.004, ask, trace.reach.x, SEEN)) {
        open = 0.0;
    }
    let sky = select(ambient_light(side), ibl_diffuse(side) * frame.sky.z, frame.sky.z > 0.0 && frame.ibl.x > 0.0);
    let bounced = probe_irradiance(at, side);
    let closed = mix(1.0, 0.3 + 0.7 * tip, clamp(lost / 60.0, 0.0, 1.0));
    return light + base * (sky * open + bounced.rgb * bounced.a) * closed;
}

// The nearest surface along a ray and the light it sends back. `cone` = width of the ray at its start and per metre.
fn look(start: vec3<f32>, dir: vec3<f32>, cone: vec2<f32>, pixel: vec2<u32>, salt: u32) -> Found {
    var found: Found;
    var rq: ray_query;
    rayQueryInitialize(&rq, solid_scene, RayDesc(RAY_FLAG_NONE, SEEN | SEEN_HAIR, 0.0, trace.reach.x, start, dir));
    while (rayQueryProceed(&rq)) {
        let c = rayQueryGetCandidateIntersection(&rq);
        if (c.kind == RAY_QUERY_INTERSECTION_TRIANGLE && is_solid(c, dir)) {
            rayQueryConfirmIntersection(&rq);
        }
    }
    let hit = rayQueryGetCommittedIntersection(&rq);
    if (hit.kind == RAY_QUERY_INTERSECTION_NONE) {
        return found;
    }
    found.hit = true;
    found.t = hit.t;
    let thing = things[hit.instance_custom_data];
    let c = corners(thing, hit.primitive_index);
    let w = vec3<f32>(1.0 - hit.barycentrics.x - hit.barycentrics.y, hit.barycentrics);
    let to_object = mat3x3<f32>(hit.world_to_object[0], hit.world_to_object[1], hit.world_to_object[2]);
    let to_world = mat3x3<f32>(hit.object_to_world[0], hit.object_to_world[1], hit.object_to_world[2]);
    let a = word3(c.x);
    let side1 = to_world * (word3(c.y) - a);
    let side2 = to_world * (word3(c.z) - a);
    let cross_sides = cross(side1, side2);
    let area = length(cross_sides);
    var flat_n = cross_sides / max(area, 1e-20);
    var n = (word3(c.x + 3u) * w.x + word3(c.y + 3u) * w.y + word3(c.z + 3u) * w.z) * to_object;
    n = select(flat_n, normalize(n), dot(n, n) > 1e-20);
    flat_n = select(flat_n, -flat_n, dot(flat_n, dir) > 0.0);
    n = select(n, -n, dot(n, flat_n) < 0.0);
    if ((thing.info.w & STRANDS) != 0u) {
        // Of the two triangles of a piece, one has its second side along the strand, the other the first.
        let along = normalize(select(side2, side1, (hit.primitive_index & 1u) == 1u) + vec3<f32>(1e-9));
        let own = word3(c.x + 12u) * w.x + word3(c.y + 12u) * w.y + word3(c.z + 12u) * w.z;
        let tip = word2(c.x + 6u).x * w.x + word2(c.y + 6u).x * w.y + word2(c.z + 6u).x * w.z;
        let luck = vec4<f32>(random(pixel, salt), random(pixel, salt + 1u));
        let lost = fract(luck.x * 61.8 + luck.w);
        let light = strand_light(start + dir * hit.t, dir, along, tip, own, thing.glow.rgb, thing.surface.w, vec4<f32>(luck.xyz, lost));
        found.light = min(light, vec3<f32>(BRIGHTEST));
        return found;
    }
    let uv0 = word2(c.x + 6u) * thing.uv.xy;
    let uv1 = word2(c.y + 6u) * thing.uv.xy;
    let uv2 = word2(c.z + 6u) * thing.uv.xy;
    let uv = uv0 * w.x + uv1 * w.y + uv2 * w.z + thing.uv.zw;
    let e1 = uv1 - uv0;
    let e2 = uv2 - uv0;
    let uv_area = abs(e1.x * e2.y - e1.y * e2.x);
    let width = cone.x + cone.y * hit.t;
    let slant = abs(dot(flat_n, dir));
    let base_id = thing.info.z & 1023u;
    let glow_id = (thing.info.z >> 10u) & 1023u;
    let orm_id = (thing.info.z >> 20u) & 1023u;
    let level = picture_level(thing.info.w >> 8u, uv_area, area, width, slant);
    let own = word3(c.x + 12u) * w.x + word3(c.y + 12u) * w.y + word3(c.z + 12u) * w.z;
    let base = thing.color.rgb * own * textureSampleLevel(pictures[base_id], picture_sampler, uv, level).rgb;
    let glow_level = picture_level(thing.info.w >> 14u, uv_area, area, width, slant);
    let glow = thing.glow.rgb * textureSampleLevel(pictures[glow_id], picture_sampler, uv, glow_level).rgb;
    if ((thing.info.w & UNLIT) != 0u) {
        found.light = base + glow;
        return found;
    }
    var orm = vec3<f32>(1.0);
    if (orm_id != 0u) {
        orm = textureSampleLevel(pictures[orm_id], picture_sampler, uv, picture_level(thing.info.w >> 20u, uv_area, area, width, slant)).rgb;
        if ((thing.info.w & RAW_ORM) != 0u) {
            orm = linear_to_srgb(orm); // read through a color texture, but these are numbers
        }
    }
    let metal = clamp(thing.surface.x * orm.b, 0.0, 1.0);
    let rough = clamp(thing.surface.y * orm.g, 0.0, 1.0);

    let p = start + dir * hit.t + flat_n * (0.004 + 0.0005 * hit.t);
    let luck = random(pixel, salt);
    var diffuse = lamp_light(p, n, luck.x);
    let to_sun = normalize(-frame.sun_dir.xyz);
    let sun = max(dot(n, to_sun), 0.0);
    if (sun > 0.0 && max(frame.sun_color.r, max(frame.sun_color.g, frame.sun_color.b)) > 0.0) {
        if (frame.shadow.x < 0.5 || !is_blocked(p, to_sun, trace.reach.x, SHADES_SUN)) {
            diffuse = diffuse + frame.sun_color.rgb * sun * cloud_shadow(p);
        }
    }
    // The sky does not shine into a closed room: one ray asks whether this place sees it. A metal shows one direction only.
    let bent = reflect(dir, n);
    let ask = select(around(n, random(pixel, salt + 1u)), bent, metal > 0.5);
    var open = 1.0;
    if (frame.sky.z > 0.0 && is_blocked(p, ask, trace.reach.x, SEEN)) {
        open = 0.0;
    }
    let sky = select(ambient_light(n), ibl_diffuse(n) * frame.sky.z, frame.sky.z > 0.0 && frame.ibl.x > 0.0);
    let bounced = probe_irradiance(p, n);
    diffuse = diffuse + (sky * open + bounced.rgb * bounced.a) * orm.r;
    // A metal has no light of its own: what it would mirror is taken from the sky and the lamps around it.
    // Where something stands in front of the sky, a dim even light takes the place of a third bounce.
    let mirrored = mix(sky * 0.4, ambient_reflection(bent, max(rough, 0.3)), open) + diffuse * 0.5;
    found.light = min(base * mix(diffuse, mirrored, metal) + glow, vec3<f32>(BRIGHTEST));
    return found;
}

fn lamp_shadow(slot: u32, s: Start) -> f32 {
    let index = trace.lamps[slot / 4u][slot % 4u];
    if (index == 0u) {
        return 1.0;
    }
    let li = lights[index - 1u];
    let to = li.position.xyz - s.p;
    let dist = length(to);
    let l = to / max(dist, 1e-4);
    let rect = li.color.w > 1.5;
    let cone = select(-2.0, li.direction.w, li.color.w > 0.5 && !rect);
    if (dist >= li.position.w || dot(-l, li.direction.xyz) < cone) {
        return 1.0;
    }
    let u = random(s.pixel, 20u + slot);
    var aim = li.position.xyz;
    if (rect) {
        let up = cross(li.right.xyz, li.direction.xyz);
        aim = aim + li.right.xyz * ((u.x * 2.0 - 1.0) * li.right.w) + up * ((u.y * 2.0 - 1.0) * bitcast<f32>(li.extra.w));
    } else {
        let r = sqrt(u.x) * trace.reach.z;
        aim = aim + basis(l) * vec3<f32>(r * cos(TAU * u.y), r * sin(TAU * u.y), 0.0);
    }
    let way = aim - s.p;
    let far = length(way);
    let dir = way / max(far, 1e-4);
    if (dot(s.n, dir) <= 0.0) {
        return 0.0;
    }
    // What is closer to the lamp than its shadow map would see is its own housing.
    return select(1.0, 0.0, is_blocked(s.p, dir, max(far - 0.05, 0.0), SHADES_LAMPS));
}

struct Shadows {
    @location(0) near: vec4<f32>,
    @location(1) more: vec4<f32>,
};

@fragment
fn fs_shadows(@builtin(position) clip: vec4<f32>) -> Shadows {
    var out = Shadows(vec4<f32>(1.0), vec4<f32>(1.0));
    let s = start(clip);
    if (!s.known) {
        return out;
    }
    if (frame.shadow.x > 0.5) {
        let to_sun = normalize(-frame.sun_dir.xyz);
        let u = random(s.pixel, 1u);
        let r = sqrt(u.x) * trace.reach.y;
        let dir = normalize(to_sun + basis(to_sun) * vec3<f32>(r * cos(TAU * u.y), r * sin(TAU * u.y), 0.0));
        out.near.x = select(0.0, 1.0, dot(s.n, dir) > 0.0 && !is_blocked(s.p, dir, trace.reach.x, SHADES_SUN));
    }
    out.near.y = lamp_shadow(0u, s);
    out.near.z = lamp_shadow(1u, s);
    out.near.w = lamp_shadow(2u, s);
    out.more.x = lamp_shadow(3u, s);
    out.more.y = lamp_shadow(4u, s);
    out.more.z = lamp_shadow(5u, s);
    out.more.w = lamp_shadow(6u, s);
    return out;
}

// A normal of the small facets the viewer sees (Heitz 2018, "Sampling the GGX Distribution of Visible Normals").
fn facet(v: vec3<f32>, alpha: f32, u: vec2<f32>) -> vec3<f32> {
    let vh = normalize(vec3<f32>(alpha * v.xy, v.z));
    let across = dot(vh.xy, vh.xy);
    let t1 = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(-vh.y, vh.x, 0.0) / sqrt(max(across, 1e-12)), across > 1e-9);
    let t2 = cross(vh, t1);
    let r = sqrt(u.x);
    let a = r * cos(TAU * u.y);
    let s = 0.5 * (1.0 + vh.z);
    let b = (1.0 - s) * sqrt(max(1.0 - a * a, 0.0)) + s * r * sin(TAU * u.y);
    let h = t1 * a + t2 * b + vh * sqrt(max(1.0 - a * a - b * b, 0.0));
    return normalize(vec3<f32>(alpha * h.xy, max(h.z, 1e-4)));
}

@fragment
fn fs_reflections(@builtin(position) clip: vec4<f32>) -> @location(0) vec4<f32> {
    let s = start(clip);
    let share = 1.0 - smoothstep(ROUGHEST - 0.15, ROUGHEST, s.roughness);
    if (!s.known || share <= 0.0) {
        return vec4<f32>(0.0);
    }
    var h = s.n;
    let alpha = s.roughness * s.roughness;
    if (s.roughness > 0.05) {
        let axes = basis(s.n);
        // The longest tail of the lobe is left out: it brings most of the noise and little of the light.
        let u = random(s.pixel, 2u) * vec2<f32>(0.9, 1.0);
        h = axes * facet(normalize(vec3<f32>(dot(s.to_eye, axes[0]), dot(s.to_eye, axes[1]), max(dot(s.to_eye, s.n), 1e-3))), alpha, u);
    }
    var dir = reflect(-s.to_eye, h);
    let below = dot(dir, s.n);
    if (below <= 0.0) {
        dir = normalize(dir + s.n * (1e-3 - 2.0 * below));
    }
    let cone = vec2<f32>(trace.view.x * trace.size.z * select(s.depth, 1.0, trace.view.y > 0.5), trace.view.x * trace.size.z + alpha * 0.5);
    let found = look(s.p, dir, cone, s.pixel, 3u);
    if (!found.hit) {
        return vec4<f32>(0.0);
    }
    let known = share * (1.0 - smoothstep(trace.reach.x * 0.8, trace.reach.x, found.t));
    return vec4<f32>(found.light * known, known);
}

@fragment
fn fs_light(@builtin(position) clip: vec4<f32>) -> @location(0) vec4<f32> {
    let s = start(clip);
    if (!s.known) {
        return vec4<f32>(0.0);
    }
    let dir = around(s.n, random(s.pixel, 5u));
    let shade = trace.amount.y;
    let bounce = trace.amount.z;
    if (bounce <= 0.0) {
        // Occlusion alone needs a short ray and no light.
        var near = 0.0;
        // Its length is chosen so that what is far darkens less.
        let far = trace.reach.w * random(s.pixel, 6u).x;
        if (is_blocked(s.p, dir, max(far, 0.01), SEEN)) {
            near = 1.0;
        }
        return vec4<f32>(0.0, 0.0, 0.0, near * shade);
    }
    let found = look(s.p, dir, vec2<f32>(0.0, 0.25), s.pixel, 7u);
    if (!found.hit) {
        return vec4<f32>(0.0);
    }
    let known = bounce * (1.0 - smoothstep(trace.reach.x * 0.8, trace.reach.x, found.t));
    let dark = shade * (1.0 - clamp(found.t / trace.reach.w, 0.0, 1.0));
    return vec4<f32>(found.light * known, max(known, dark));
}

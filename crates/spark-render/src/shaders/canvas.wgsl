// Spark 2D canvas: textured, vertex-colored triangles in virtual pixels (origin top-left, Y down), lit per pixel by
// up to 64 2D lights. Shadow lights read a polar shadow map built by `cs_shadow` from this frame's occluder segments.

const TAU: f32 = 6.283185307179586;
const ANGULAR: u32 = 512u;
// Mirrors spark_core::canvas::MAX_LIGHTS_2D and MAX_OCCLUDERS_2D (the uniform / storage buffer sizes).
const MAX_LIGHTS: u32 = 64u;
const MAX_OCCLUDERS: u32 = 4096u;
// `pow(0, 0)` is undefined: a zero falloff exponent becomes a hard edge instead.
const MIN_FALLOFF: f32 = 0.1;
// A pixel within this distance of the segment hit counts as lit: hides the half-texel step of the polar map.
const SHADOW_BIAS: f32 = 0.5;
// Fixed taps across the soft edge: the same scene gives the same pixels in every run.
const TAPS: u32 = 5u;
// Directions closer to parallel than this never cross (avoids dividing by ~0).
const PARALLEL_EPSILON: f32 = 1e-6;
// Guard for the angular width of the soft edge: at the light's own center it would divide by zero.
const MIN_DISTANCE: f32 = 1.0;

struct Light {
    pos_radius: vec4<f32>,   // center x, y, reach, falloff
    color: vec4<f32>,        // linear RGB
    energy_soft: vec2<f32>,  // strength, soft shadow width in virtual pixels
    at: u32,                 // first global vertex index the light reaches
    layer: u32,              // 0 scene, 1 ui
    flags: u32,              // bit 0: casts shadows
    pad0: u32,
    pad1: u32,
    pad2: u32,
};

struct Canvas {
    scale_offset: vec4<f32>,  // virtual px -> clip space: pos * xy + zw
    ambient: vec4<f32>,       // linear RGB every draw starts from
    counts: vec4<u32>,        // lights, occluders, scene vertices, first vertex of the pictures in textures
    lights: array<Light, 64>,
};

@group(0) @binding(0) var<uniform> canvas: Canvas;
@group(0) @binding(1) var shadow_map: texture_2d<f32>;

// Compute-only resources (never used by the vertex / fragment entry points).
@group(0) @binding(1) var<storage, read> occluders: array<vec4<f32>>;
@group(0) @binding(2) var shadows: texture_storage_2d<r32float, write>;

// One shaped box or outlined text of the frame (spark_core::shape::ShapeRecord). Record 0 is never read.
struct Shape {
    half: vec2<f32>,
    soft: f32,
    kind: u32,
    radius: vec4<f32>,
    fill2: vec4<f32>,
    border: vec4<f32>,
    gradient: f32,
    dir_x: f32,
    dir_y: f32,
    border_width: f32,
    area: vec4<f32>,
    extra: vec4<f32>,
};

const SHAPE_BOX: u32 = 1u;
const SHAPE_SHADOW: u32 = 2u;
const SHAPE_BACKDROP: u32 = 3u;
const SHAPE_TEXT: u32 = 4u;

@group(0) @binding(2) var<storage, read> shapes: array<Shape>;

@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var tex_sampler: sampler;

struct VsIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) shape: u32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) pixel: vec2<f32>,
    @location(3) @interpolate(flat) index: u32,
    @location(4) @interpolate(flat) shape: u32,
};

@vertex
fn vs_main(v: VsIn, @builtin(vertex_index) index: u32) -> VsOut {
    var out: VsOut;
    out.clip = vec4<f32>(v.pos * canvas.scale_offset.xy + canvas.scale_offset.zw, 0.0, 1.0);
    out.uv = v.uv;
    out.color = v.color;
    out.pixel = v.pos;
    // The draw range's `firstVertex` is included, so this is the vertex index in the whole canvas buffer.
    out.index = index;
    out.shape = v.shape;
    return out;
}

// Particles born one after another (spark_core::canvas::ParticleRun). Nothing is stored about a single one: its number
// gives its random values, its age the rest.
struct Run {
    place: vec4<f32>,      // the emitter at the first birth, its way until the next one
    time: vec4<f32>,       // age of the first, time between births, life from / to
    speed: vec4<f32>,      // from, to, direction, half cone
    force: vec4<f32>,      // gravity, drag, radius of the emitter
    size: vec4<f32>,       // birth, death, angle from / to
    color0: vec4<f32>,
    color1: vec4<f32>,
    spin: vec2<f32>,
    seed: u32,
    first: u32,
    count: u32,
    vertex: u32,
    pad0: u32,
    pad1: u32,
};

@group(0) @binding(3) var<storage, read> runs: array<Run>;

fn pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

@vertex
fn vs_particle(@builtin(vertex_index) vertex: u32, @builtin(instance_index) number: u32) -> VsOut {
    let run = runs[vertex / 6u];
    // Six numbers from 0 to 1 that belong to this particle.
    var state = pcg(run.first + number + pcg(run.seed));
    var r: array<f32, 7>;
    for (var i = 0; i < 7; i++) {
        state = pcg(state);
        r[i] = f32(state >> 8u) / 16777216.0;
    }
    let age = run.time.x - f32(number) * run.time.y;
    let life = mix(run.time.z, run.time.w, r[0]);
    let k = age / life;
    var out: VsOut;
    out.index = run.vertex;
    out.shape = 0u;
    let size = max(mix(run.size.x, run.size.y, k), 0.0);
    let color = mix(run.color0, run.color1, clamp(k, 0.0, 1.0));
    if (age < 0.0 || k >= 1.0 || size <= 0.0 || color.a <= 0.0) {
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let born = run.place.xy + run.place.zw * f32(number) + run.force.w * sqrt(r[1]) * vec2<f32>(cos(r[2] * TAU), sin(r[2] * TAU));
    let direction = run.speed.z + (r[3] * 2.0 - 1.0) * run.speed.w;
    let velocity = mix(run.speed.x, run.speed.y, r[4]) * vec2<f32>(cos(direction), sin(direction));
    // Air that takes a share of the speed, and a steady pull: both add up to a closed form.
    let gravity = run.force.xy;
    let drag = run.force.z;
    var at = born;
    if (drag * age > 1e-3) {
        let slowed = (1.0 - exp(-drag * age)) / drag;
        at += velocity * slowed + gravity * (age - slowed) / drag;
    } else {
        at += velocity * age + gravity * (0.5 * age * age);
    }
    let corner = vertex % 6u;
    let uv = vec2<f32>(select(0.0, 1.0, corner == 1u || corner == 2u || corner == 4u), select(0.0, 1.0, corner == 2u || corner >= 4u));
    let angle = mix(run.size.z, run.size.w, r[5]) + mix(run.spin.x, run.spin.y, r[6]) * age;
    let p = (uv - 0.5) * size;
    let pos = at + vec2<f32>(p.x * cos(angle) - p.y * sin(angle), p.x * sin(angle) + p.y * cos(angle));
    out.clip = vec4<f32>(pos * canvas.scale_offset.xy + canvas.scale_offset.zw, 0.0, 1.0);
    out.uv = uv;
    out.color = vec4<f32>(linear(color.rgb), color.a);
    out.pixel = pos;
    return out;
}

/// One texel of a light's row: the distance to the nearest occluder along that angle, or the light's radius.
fn shadow_distance(light_index: u32, texel: i32) -> f32 {
    let wrapped = ((texel % i32(ANGULAR)) + i32(ANGULAR)) % i32(ANGULAR);
    return textureLoad(shadow_map, vec2<i32>(wrapped, i32(light_index)), 0).r;
}

/// How much of a shadow light reaches a pixel: 1 clear, 0 behind an occluder. A soft light averages a fixed 5-tap
/// pattern across its edge, so the same scene gives the same pixels in every run.
fn shadow_visibility(light_index: u32, delta: vec2<f32>, distance: f32, soft: f32) -> f32 {
    // The map's texel 0 is angle 0 (+x); `fract` wraps atan2's -pi..pi onto the same circle.
    let center = fract(atan2(delta.y, delta.x) / TAU + 1.0);  // 0..1 around the light
    let base = center * f32(ANGULAR);
    if (soft <= 0.0) {
        return select(0.0, 1.0, distance <= shadow_distance(light_index, i32(round(base))) + SHADOW_BIAS);
    }
    // Half of the soft edge in angular texels at this distance: the edge is `soft` virtual pixels wide.
    let half = soft * 0.5 / max(distance, MIN_DISTANCE) * f32(ANGULAR) / TAU;
    var clear = 0.0;
    for (var i = 0u; i < TAPS; i += 1u) {
        let k = f32(i) / f32(TAPS - 1u) * 2.0 - 1.0;  // -1 .. 1
        let stored = shadow_distance(light_index, i32(round(base + k * half)));
        clear += select(0.0, 1.0, distance <= stored + SHADOW_BIAS);
    }
    return clear / f32(TAPS);
}

/// Distance to the edge of a rounded box around the origin, negative inside. `r` = top left, top right, bottom right,
/// bottom left.
fn box_distance(p: vec2<f32>, half: vec2<f32>, r: vec4<f32>) -> f32 {
    let side = select(vec2<f32>(r.x, r.w), vec2<f32>(r.y, r.z), p.x > 0.0);
    let radius = select(side.x, side.y, p.y > 0.0);
    let q = abs(p) - half + radius;
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - radius;
}

/// `top` over `below`, straight alpha.
fn over(top: vec4<f32>, below: vec4<f32>) -> vec4<f32> {
    let a = top.a + below.a * (1.0 - top.a);
    let rgb = top.rgb * top.a + below.rgb * below.a * (1.0 - top.a);
    return vec4<f32>(rgb / max(a, 1e-5), a);
}

/// The color of a fragment of a shape before the lights. `sampled` is its texture, `width` the size of a pixel in the
/// units of the shape.
fn shape_color(s: Shape, local: vec2<f32>, tint: vec4<f32>, sampled: vec4<f32>, width: f32) -> vec4<f32> {
    if (s.kind == SHAPE_TEXT) {
        // The atlas holds distances: 0.5 at the edge, 0 and 1 at the reach of the field.
        let d = (sampled.a - 0.5) * 2.0 * s.half.x;
        if (s.border_width <= 0.0 && s.soft <= 0.0) {
            return vec4<f32>(tint.rgb, tint.a * clamp(d / width + 0.5, 0.0, 1.0));
        }
        // The pass under the letters: the outline, and the glow around it.
        // Neither goes farther than the field knows, or the edge of its picture would show.
        let reach = s.half.x * 0.96;
        let border = min(s.border_width, reach);
        let outline = vec4<f32>(s.border.rgb, s.border.a * clamp((d + border) / width + 0.5, 0.0, 1.0));
        if (s.soft <= 0.0) {
            return outline;
        }
        let glow = max(min(s.soft, reach - border), 1e-3);
        let fade = clamp((d + border + glow) / glow, 0.0, 1.0);
        return over(outline, vec4<f32>(s.extra.rgb, s.extra.a * fade * fade));
    }
    let d = box_distance(local, s.half, s.radius);
    if (s.kind == SHAPE_SHADOW) {
        let covered = clamp(0.5 - box_distance(local + s.area.xy, s.area.zw, s.extra) / width, 0.0, 1.0);
        return vec4<f32>(tint.rgb, tint.a * (1.0 - smoothstep(-s.soft, s.soft, d)) * (1.0 - covered));
    }
    let cover = clamp(0.5 - d / width, 0.0, 1.0);
    if (s.kind == SHAPE_BACKDROP) {
        return vec4<f32>(sampled.rgb, cover);
    }
    var fill = tint;
    if (s.gradient > 0.0) {
        let p = local / max(s.half, vec2<f32>(1e-4));
        let direction = vec2<f32>(s.dir_x, s.dir_y);
        let along = dot(p, direction) / max(abs(direction.x) + abs(direction.y), 1e-4) * 0.5 + 0.5;
        let t = clamp(select(along, length(p), s.gradient > 1.5), 0.0, 1.0);
        // Mixed close to how the eye sees brightness, like CSS: a linear mix looks washed out in the middle.
        let mixed = mix(sqrt(tint.rgb), sqrt(s.fill2.rgb), t);
        fill = vec4<f32>(mixed * mixed, mix(tint.a, s.fill2.a, t));
    }
    fill *= sampled;
    if (s.border_width > 0.0) {
        let edge = clamp(0.5 + (d + s.border_width) / width, 0.0, 1.0);
        fill = over(vec4<f32>(s.border.rgb, s.border.a * edge), fill);
    }
    return vec4<f32>(fill.rgb, fill.a * cover);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let shape = shapes[in.shape];
    var uv = in.uv;
    if (in.shape != 0u) {
        if (shape.kind == SHAPE_BOX) {
            uv = shape.area.xy + clamp(in.uv / (shape.half * 2.0) + 0.5, vec2<f32>(0.0), vec2<f32>(1.0)) * shape.area.zw;
        } else if (shape.kind == SHAPE_BACKDROP) {
            uv = in.pixel * canvas.scale_offset.xy * vec2<f32>(0.5, -0.5);
        }
    }
    let sampled = textureSample(tex, tex_sampler, uv);
    // How far one pixel goes in the units of the shape: the size of a box, or the field of the glyph.
    let step = fwidth(in.uv);
    let field_step = fwidth(sampled.a) * 2.0 * shape.half.x;
    var color = sampled * in.color;
    if (in.shape != 0u) {
        let width = select(max(step.x, step.y), field_step, shape.kind == SHAPE_TEXT);
        color = shape_color(shape, in.uv, in.color, sampled, max(width, 1e-4));
        if (shape.kind == SHAPE_BACKDROP) {
            // Already lit where it was drawn.
            return color;
        }
    }
    if (in.index >= canvas.counts.w) {
        // A picture in a texture: the world lights it.
        return color;
    }
    let layer = select(1u, 0u, in.index < canvas.counts.z);
    var light_sum = canvas.ambient.rgb;
    let count = min(canvas.counts.x, MAX_LIGHTS);
    for (var i = 0u; i < count; i += 1u) {
        let l = canvas.lights[i];
        if (l.at > in.index || l.layer != layer) {
            continue;
        }
        if (l.energy_soft.x <= 0.0 || l.pos_radius.z <= 0.0) {
            continue;
        }
        let delta = in.pixel - l.pos_radius.xy;
        let distance = length(delta);
        if (distance >= l.pos_radius.z) {
            continue;
        }
        let falloff = pow(max(1.0 - distance / l.pos_radius.z, 0.0), max(l.pos_radius.w, MIN_FALLOFF));
        var k = l.energy_soft.x * falloff;
        if ((l.flags & 1u) != 0u && canvas.counts.y > 0u) {
            k *= shadow_visibility(i, delta, distance, l.energy_soft.y);
        }
        if (k <= 0.0) {
            continue;
        }
        light_sum += l.color.rgb * k;
    }
    // Alpha comes from the texture and the unlit vertex color, never from the lights.
    return vec4<f32>(color.rgb * clamp(light_sum, vec3<f32>(0.0), vec3<f32>(1.0)), color.a);
}

/// Fills the polar shadow map: one invocation per angular texel, one row per 2D light. Non-shadow lights leave their
/// row unwritten; the fragment shader only samples a row it knows is a shadow light.
@compute @workgroup_size(64, 1, 1)
fn cs_shadow(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= ANGULAR || id.y >= canvas.counts.x) {
        return;
    }
    let l = canvas.lights[id.y];
    if ((l.flags & 1u) == 0u || l.energy_soft.x <= 0.0 || l.pos_radius.z <= 0.0) {
        return;
    }
    let origin = l.pos_radius.xy;
    let radius = l.pos_radius.z;
    let angle = (f32(id.x) + 0.5) * TAU / f32(ANGULAR);
    let dir = vec2<f32>(cos(angle), sin(angle));
    var nearest = radius;
    let count = min(canvas.counts.y, MAX_OCCLUDERS);
    for (var i = 0u; i < count; i += 1u) {
        let s = occluders[i];
        let a = s.xy;
        let ab = s.zw - a;
        let denom = dir.x * ab.y - dir.y * ab.x;
        if (abs(denom) < PARALLEL_EPSILON) {
            continue;
        }
        let q = a - origin;
        let t = (q.x * ab.y - q.y * ab.x) / denom;  // along the ray
        let u = (q.x * dir.y - q.y * dir.x) / denom;  // along the segment
        if (t >= 0.0 && t < nearest && u >= 0.0 && u <= 1.0) {
            nearest = t;
        }
    }
    textureStore(shadows, vec2<i32>(i32(id.x), i32(id.y)), vec4<f32>(nearest, 0.0, 0.0, 0.0));
}

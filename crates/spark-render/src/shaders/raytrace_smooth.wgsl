// Turns the few noisy rays of a frame into a steady picture: what earlier frames found is moved to where it is now and
// averaged in, then neighbours on the same surface share what is left of the noise.

struct View {
    inv_view_proj: mat4x4<f32>,
    before: mat4x4<f32>,   // world -> clip of the last frame, with its jitter
    size: vec4<f32>,       // traced image, scene pixels for each of its pixels, 1 = orthographic
    planes: vec4<f32>,     // near, far, 1 = earlier frames are of use
};

struct Job {
    info: vec4<f32>,       // blur: distance of the neighbours, 1 = as wide as the surface is rough; average: most frames
    fresh: vec4<f32>,      // channels whose past belongs to another lamp
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> job: Job;
@group(0) @binding(2) var full_depth: texture_depth_2d;
@group(0) @binding(3) var full_surface: texture_2d<f32>;
@group(0) @binding(4) var guide: texture_2d<f32>;       // view depth, folded normal, roughness
@group(0) @binding(5) var old_guide: texture_2d<f32>;
@group(0) @binding(6) var age: texture_2d<f32>;         // frames averaged so far
@group(0) @binding(7) var signal: texture_2d<f32>;
@group(0) @binding(8) var old_signal: texture_2d<f32>;

const MOST_FRAMES: f32 = 64.0;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

fn fold(n: vec3<f32>) -> vec2<f32> {
    let e = n.xy / (abs(n.x) + abs(n.y) + abs(n.z));
    let turned = (1.0 - abs(e.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), e >= vec2<f32>(0.0));
    return select(turned, e, n.z >= 0.0);
}

fn unfold(e: vec2<f32>) -> vec3<f32> {
    var n = vec3<f32>(e, 1.0 - abs(e.x) - abs(e.y));
    let t = max(-n.z, 0.0);
    n.x = n.x - select(-t, t, n.x >= 0.0);
    n.y = n.y - select(-t, t, n.y >= 0.0);
    return normalize(n);
}

fn view_depth(clip: vec4<f32>) -> f32 {
    return select(clip.w, view.planes.y - clip.z * (view.planes.y - view.planes.x), view.size.w > 0.5);
}

fn raw_depth(depth: f32) -> f32 {
    let near = view.planes.x;
    let far = view.planes.y;
    let seen = near * (far / max(depth, 1e-4) - 1.0) / (far - near);
    return select(seen, (far - depth) / (far - near), view.size.w > 0.5);
}

fn full_pixel(p: vec2<i32>) -> vec2<i32> {
    return min(p * i32(view.size.z), vec2<i32>(textureDimensions(full_depth)) - 1);
}

fn world_at(p: vec2<i32>, raw: f32) -> vec3<f32> {
    let uv = (vec2<f32>(full_pixel(p)) + 0.5) / vec2<f32>(textureDimensions(full_depth));
    let at = view.inv_view_proj * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, raw, 1.0);
    return at.xyz / at.w;
}

// Where a place was in the last frame: xy = traced pixel (whole numbers = centers), z = its depth then, w = 1 when on screen.
fn before(p: vec3<f32>) -> vec3<f32> {
    let clip = view.before * vec4<f32>(p, 1.0);
    if (clip.w <= 1e-4) {
        return vec3<f32>(-10.0, -10.0, 0.0);
    }
    let ndc = clip.xy / clip.w;
    let full = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * vec2<f32>(textureDimensions(full_depth)) - 0.5;
    return vec3<f32>(full / view.size.z, view_depth(clip));
}

// The part of the old picture's pixel `cell` that shows the same surface.
fn same(cell: vec2<i32>, depth: f32, n: vec3<f32>) -> f32 {
    let size = vec2<i32>(view.size.xy);
    if (any(cell < vec2<i32>(0)) || any(cell >= size)) {
        return 0.0;
    }
    let old = textureLoad(old_guide, cell, 0);
    if (old.x <= 0.0 || abs(old.x - depth) > 0.03 * depth + 0.03) {
        return 0.0;
    }
    return select(0.0, 1.0, dot(unfold(old.yz), n) > 0.7);
}

struct Guide {
    @location(0) guide: vec4<f32>,
    @location(1) age: vec4<f32>,
};

@fragment
fn fs_guide(@builtin(position) clip: vec4<f32>) -> Guide {
    var out = Guide(vec4<f32>(0.0), vec4<f32>(0.0));
    let p = vec2<i32>(clip.xy);
    let at = full_pixel(p);
    let raw = textureLoad(full_depth, at, 0);
    let surface = textureLoad(full_surface, at, 0);
    if (raw <= 0.0 || dot(surface.xyz, surface.xyz) < 0.25) {
        return out;
    }
    let near = view.planes.x;
    let far = view.planes.y;
    let depth = select(far * near / (near + raw * (far - near)), far - raw * (far - near), view.size.w > 0.5);
    let n = normalize(surface.xyz);
    out.guide = vec4<f32>(depth, fold(n), surface.w);
    out.age.x = 1.0;
    if (view.planes.z > 0.5) {
        let was = before(world_at(p, raw));
        let corner = floor(was.xy);
        let part = was.xy - corner;
        var sum = 0.0;
        var total = 0.0;
        for (var k = 0u; k < 4u; k = k + 1u) {
            let o = vec2<f32>(f32(k & 1u), f32(k >> 1u));
            let share = mix(1.0 - part, part, o);
            let cell = vec2<i32>(corner + o);
            let weight = share.x * share.y * same(cell, was.z, n);
            if (weight > 0.0) {
                sum = sum + textureLoad(age, cell, 0).x * weight;
                total = total + weight;
            }
        }
        if (total > 0.05) {
            out.age.x = min(sum / total + 1.0, MOST_FRAMES);
        }
    }
    return out;
}

@fragment
fn fs_average(@builtin(position) clip: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(clip.xy);
    let now = textureLoad(signal, p, 0);
    let here = textureLoad(guide, p, 0);
    let frames = textureLoad(age, p, 0).x;
    if (here.x <= 0.0 || frames < 1.5) {
        return now;
    }
    let last = vec2<i32>(view.size.xy) - 1;
    // What the neighbours find now tells what the past may still claim.
    var mean = vec4<f32>(0.0);
    var square = vec4<f32>(0.0);
    var count = 0.0;
    let around = 2;
    for (var y = -around; y <= around; y = y + 1) {
        for (var x = -around; x <= around; x = x + 1) {
            let q = clamp(p + vec2<i32>(x, y), vec2<i32>(0), last);
            if (abs(textureLoad(guide, q, 0).x - here.x) > 0.05 * here.x + 0.05) {
                continue;
            }
            let v = textureLoad(signal, q, 0);
            mean = mean + v;
            square = square + v * v;
            count = count + 1.0;
        }
    }
    mean = mean / max(count, 1.0);
    let spread = sqrt(max(square / max(count, 1.0) - mean * mean, vec4<f32>(0.0)));
    let was = before(world_at(p, raw_depth(here.x)));
    let corner = floor(was.xy);
    let part = was.xy - corner;
    let n = unfold(here.yz);
    var old = vec4<f32>(0.0);
    var total = 0.0;
    for (var k = 0u; k < 4u; k = k + 1u) {
        let o = vec2<f32>(f32(k & 1u), f32(k >> 1u));
        let share = mix(1.0 - part, part, o);
        let cell = vec2<i32>(corner + o);
        let weight = share.x * share.y * same(cell, was.z, n);
        if (weight > 0.0) {
            old = old + textureLoad(old_signal, cell, 0) * weight;
            total = total + weight;
        }
    }
    if (total <= 0.05) {
        return now;
    }
    old = old / total;
    // Few rays rarely hit something small: with 25 of them a thirtieth more than the spread is still plausible.
    let slack = spread * 1.5 + 0.03 * mean + 0.02;
    old = clamp(old, mean - slack, mean + slack);
    var most = job.info.x;
    if (job.info.y > 0.5) {
        // What a mirror shows does not move like its surface: with a moving camera only the last few pictures fit.
        let moved = smoothstep(0.2, 1.5, distance(was.xy, vec2<f32>(p)));
        most = mix(mix(most, 3.0, moved), most, smoothstep(0.05, 0.35, here.w));
    }
    let keep = max(vec4<f32>(1.0 / min(frames, most)), job.fresh);
    return max(mix(old, now, keep), vec4<f32>(0.0));
}

@fragment
fn fs_blur(@builtin(position) clip: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(clip.xy);
    let middle = textureLoad(signal, p, 0);
    let here = textureLoad(guide, p, 0);
    if (here.x <= 0.0) {
        return middle;
    }
    // A settled picture needs little help: details come back while nothing moves.
    let frames = textureLoad(age, p, 0).x;
    var amount = mix(1.0, job.info.z, smoothstep(4.0, 40.0, frames));
    if (job.info.y > 0.5) {
        amount = amount * smoothstep(0.05, 0.3, here.w);
    }
    if (amount <= 0.01) {
        return middle;
    }
    let start = world_at(p, raw_depth(here.x));
    let n = unfold(here.yz);
    let last = vec2<i32>(view.size.xy) - 1;
    let wide = i32(job.info.x);
    var sum = middle;
    var total = 1.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            if (x == 0 && y == 0) {
                continue;
            }
            let q = p + vec2<i32>(x, y) * wide;
            if (any(q < vec2<i32>(0)) || any(q > last)) {
                continue;
            }
            let there = textureLoad(guide, q, 0);
            if (there.x <= 0.0) {
                continue;
            }
            // Off the plane of this surface it is another one.
            let off = abs(dot(n, world_at(q, raw_depth(there.x)) - start)) / (0.004 * here.x + 0.01);
            let turn = max(dot(n, unfold(there.yz)), 0.0);
            let rough = 1.0 - smoothstep(0.1, 0.3, abs(there.w - here.w));
            let weight = amount * select(0.6, 0.36, x != 0 && y != 0) * exp(-off * off) * pow(turn, 16.0) * rough;
            sum = sum + textureLoad(signal, q, 0) * weight;
            total = total + weight;
        }
    }
    return sum / total;
}

@fragment
fn fs_keep(@builtin(position) clip: vec4<f32>) -> @location(0) vec4<f32> {
    return textureLoad(signal, vec2<i32>(clip.xy), 0);
}

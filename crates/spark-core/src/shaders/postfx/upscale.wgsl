// Spatial upscale of one finished image: `graphics.upscale = "fsr"`.
//
// Two passes after AMD FidelityFX Super Resolution 1 (MIT licence, see THIRD_PARTY_LICENSES.md):
// `easu_fs` rebuilds the image at the output size with a 12-tap kernel that is stretched along the
// local edge, `post` sharpens the result as far as the neighbours allow without a halo.
// Both work on a perceptual image (square root of linear), after tonemapping.

struct Params {
    sharpness: f32,  // 0 = soft, 1 = the sharpest
}

fn easu_load(p: vec2<i32>) -> vec3<f32> {
    let size = vec2<i32>(textureDimensions(input_texture));
    let c = textureLoad(input_texture, clamp(p, vec2<i32>(0), size - vec2<i32>(1)), 0).rgb;
    return sqrt(clamp(c / headroom(), vec3<f32>(0.0), vec3<f32>(1.0)));
}

fn easu_luma(c: vec3<f32>) -> f32 {
    return c.g + 0.5 * (c.r + c.b);
}

// Direction (xy) and edge strength (z) around one of the four nearest texels, from its cross of neighbours.
fn easu_edge(weight: f32, up: f32, left: f32, mid: f32, right: f32, down: f32) -> vec3<f32> {
    let dir = vec2<f32>(right - left, down - up);
    let steep = vec2<f32>(max(abs(right - mid), abs(mid - left)), max(abs(down - mid), abs(mid - up)));
    let len = clamp(abs(dir) / max(steep, vec2<f32>(0.00001)), vec2<f32>(0.0), vec2<f32>(1.0));
    return vec3<f32>(dir, dot(len, len)) * weight;
}

struct EasuKernel {
    dir: vec2<f32>,
    len: vec2<f32>,
    lob: f32,
    clip: f32,
};

fn easu_tap(k: EasuKernel, offset: vec2<f32>, c: vec3<f32>) -> vec4<f32> {
    let v = vec2<f32>(dot(offset, k.dir), dot(offset, vec2<f32>(-k.dir.y, k.dir.x))) * k.len;
    let d2 = min(dot(v, v), k.clip);
    // A polynomial close to a Lanczos window.
    let b = 0.4 * d2 - 1.0;
    let a = k.lob * d2 - 1.0;
    let w = (1.5625 * b * b - 0.5625) * a * a;
    return vec4<f32>(c * w, w);
}

@fragment
fn easu_fs(p: PostInput) -> @location(0) vec4<f32> {
    let at = p.uv * input_size() - 0.5;
    let base = floor(at);
    let f = at - base;
    let i = vec2<i32>(base);
    //     b c
    //   e f g h
    //   i j k l
    //     n o
    let cb = easu_load(i + vec2<i32>(0, -1));
    let cc = easu_load(i + vec2<i32>(1, -1));
    let ce = easu_load(i + vec2<i32>(-1, 0));
    let cf = easu_load(i);
    let cg = easu_load(i + vec2<i32>(1, 0));
    let ch = easu_load(i + vec2<i32>(2, 0));
    let ci = easu_load(i + vec2<i32>(-1, 1));
    let cj = easu_load(i + vec2<i32>(0, 1));
    let ck = easu_load(i + vec2<i32>(1, 1));
    let cl = easu_load(i + vec2<i32>(2, 1));
    let cn = easu_load(i + vec2<i32>(0, 2));
    let co = easu_load(i + vec2<i32>(1, 2));
    let lf = easu_luma(cf);
    let lg = easu_luma(cg);
    let lj = easu_luma(cj);
    let lk = easu_luma(ck);

    let edge = easu_edge((1.0 - f.x) * (1.0 - f.y), easu_luma(cb), easu_luma(ce), lf, lg, lj)
        + easu_edge(f.x * (1.0 - f.y), easu_luma(cc), lf, lg, easu_luma(ch), lk)
        + easu_edge((1.0 - f.x) * f.y, lf, easu_luma(ci), lj, lk, easu_luma(cn))
        + easu_edge(f.x * f.y, lg, lj, lk, easu_luma(cl), easu_luma(co));
    let length2 = dot(edge.xy, edge.xy);
    var dir = vec2<f32>(1.0, 0.0);
    if (length2 >= 1.0 / 32768.0) {
        dir = edge.xy * inverseSqrt(length2);
    }
    let strength = edge.z * edge.z * 0.25;
    let stretch = 1.0 / max(abs(dir.x), abs(dir.y));
    var k: EasuKernel;
    k.dir = dir;
    k.len = vec2<f32>(1.0 + (stretch - 1.0) * strength, 1.0 - 0.5 * strength);
    k.lob = 0.5 - 0.29 * strength;
    k.clip = 1.0 / k.lob;

    var sum = easu_tap(k, vec2<f32>(0.0, -1.0) - f, cb) + easu_tap(k, vec2<f32>(1.0, -1.0) - f, cc);
    sum += easu_tap(k, vec2<f32>(-1.0, 0.0) - f, ce) + easu_tap(k, -f, cf);
    sum += easu_tap(k, vec2<f32>(1.0, 0.0) - f, cg) + easu_tap(k, vec2<f32>(2.0, 0.0) - f, ch);
    sum += easu_tap(k, vec2<f32>(-1.0, 1.0) - f, ci) + easu_tap(k, vec2<f32>(0.0, 1.0) - f, cj);
    sum += easu_tap(k, vec2<f32>(1.0, 1.0) - f, ck) + easu_tap(k, vec2<f32>(2.0, 1.0) - f, cl);
    sum += easu_tap(k, vec2<f32>(0.0, 2.0) - f, cn) + easu_tap(k, vec2<f32>(1.0, 2.0) - f, co);
    // No ringing: stay between the four nearest texels.
    let low = min(min(cf, cg), min(cj, ck));
    let high = max(max(cf, cg), max(cj, ck));
    let c = clamp(sum.rgb / sum.w, low, high);
    return vec4<f32>(c * c * headroom(), 1.0);
}

fn post(p: PostInput) -> vec4<f32> {
    let i = vec2<i32>(p.uv * input_size());
    let b = easu_load(i + vec2<i32>(0, -1));
    let d = easu_load(i + vec2<i32>(-1, 0));
    let e = easu_load(i);
    let f = easu_load(i + vec2<i32>(1, 0));
    let h = easu_load(i + vec2<i32>(0, 1));
    let low = min(min(b, d), min(f, h));
    let high = max(max(b, d), max(f, h));
    // The strongest negative lobe that keeps every channel inside 0..1.
    let to_black = low / max(4.0 * high, vec3<f32>(0.00001));
    let to_white = (vec3<f32>(1.0) - high) / min(4.0 * low - 4.0, vec3<f32>(-0.00001));
    let lobes = max(-to_black, to_white);
    let lobe = clamp(max(lobes.r, max(lobes.g, lobes.b)), -0.1875, 0.0) * exp2(-2.0 * (1.0 - params.sharpness)) * step(0.001, params.sharpness);
    let c = clamp((lobe * (b + d + f + h) + e) / (4.0 * lobe + 1.0), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(c * c * headroom(), 1.0);
}

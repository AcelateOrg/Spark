
// Functions of the material graph (crates/spark-core/src/shader_graph.rs). They follow the generated code.

fn spark_g_hash(p: vec2<f32>) -> vec2<f32> {
    var q = fract(vec3<f32>(p.xyx) * vec3<f32>(0.1031, 0.1030, 0.0973));
    q = q + dot(q, q.yzx + 33.33);
    return fract((q.xx + q.yz) * q.zy);
}

fn spark_g_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let a = dot(spark_g_hash(i) * 2.0 - 1.0, f);
    let b = dot(spark_g_hash(i + vec2<f32>(1.0, 0.0)) * 2.0 - 1.0, f - vec2<f32>(1.0, 0.0));
    let c = dot(spark_g_hash(i + vec2<f32>(0.0, 1.0)) * 2.0 - 1.0, f - vec2<f32>(0.0, 1.0));
    let d = dot(spark_g_hash(i + vec2<f32>(1.0, 1.0)) * 2.0 - 1.0, f - vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y) * 0.7 + 0.5;
}

fn spark_g_fbm(p: vec2<f32>, octaves: f32, roughness: f32) -> f32 {
    var sum = 0.0;
    var total = 0.0;
    var size = 1.0;
    var at = p;
    for (var i = 0; i < i32(clamp(octaves, 1.0, 8.0)); i = i + 1) {
        sum = sum + spark_g_noise(at) * size;
        total = total + size;
        size = size * roughness;
        at = mat2x2<f32>(1.6, 1.2, -1.2, 1.6) * at;
    }
    return sum / total;
}

// Distance to the nearest point, distance to the border between two cells, and a number of the cell.
fn spark_g_cells(p: vec2<f32>, jitter: f32) -> vec3<f32> {
    let cell = floor(p);
    let f = fract(p);
    var nearest = 8.0;
    var way = vec2<f32>(0.0);
    var id = vec2<f32>(0.0);
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let g = vec2<f32>(f32(x), f32(y));
            let r = g + mix(vec2<f32>(0.5), spark_g_hash(cell + g), jitter) - f;
            let d = dot(r, r);
            if (d < nearest) {
                nearest = d;
                way = r;
                id = cell + g;
            }
        }
    }
    var border = 8.0;
    for (var y = -2; y <= 2; y = y + 1) {
        for (var x = -2; x <= 2; x = x + 1) {
            let g = floor(f + way) + vec2<f32>(f32(x), f32(y));
            let r = g + mix(vec2<f32>(0.5), spark_g_hash(cell + g), jitter) - f;
            let between = r - way;
            if (dot(between, between) > 1e-5) {
                border = min(border, dot(0.5 * (way + r), normalize(between)));
            }
        }
    }
    return vec3<f32>(sqrt(nearest), border, spark_g_hash(id + 7.0).x);
}

fn spark_g_checker(p: vec2<f32>) -> f32 {
    let c = floor(p);
    return abs(c.x + c.y - 2.0 * floor((c.x + c.y) * 0.5));
}

// Height of a brick (0 in the gap) and a number of it.
fn spark_g_bricks(uv: vec2<f32>, gap: f32, shift: f32) -> vec2<f32> {
    var p = uv;
    let row = floor(p.y);
    p.x = p.x + shift * (row - 2.0 * floor(row * 0.5));
    let cell = floor(p);
    let q = fract(p);
    let edge = min(min(q.x, 1.0 - q.x), min(q.y, 1.0 - q.y));
    return vec2<f32>(smoothstep(gap * 0.5, gap * 0.5 + 0.02, edge), spark_g_hash(cell + 3.0).x);
}

fn spark_g_rotate(uv: vec2<f32>, center: vec2<f32>, angle: f32) -> vec2<f32> {
    let p = uv - center;
    let s = sin(angle);
    let c = cos(angle);
    return vec2<f32>(p.x * c - p.y * s, p.x * s + p.y * c) + center;
}

fn spark_g_hsv(rgb: vec3<f32>) -> vec3<f32> {
    let high = max(max(rgb.r, rgb.g), rgb.b);
    let span = high - min(min(rgb.r, rgb.g), rgb.b);
    var h = 0.0;
    if (span > 1e-6) {
        if (high == rgb.r) {
            h = (rgb.g - rgb.b) / span;
        } else if (high == rgb.g) {
            h = (rgb.b - rgb.r) / span + 2.0;
        } else {
            h = (rgb.r - rgb.g) / span + 4.0;
        }
    }
    return vec3<f32>(fract(h / 6.0), span / max(high, 1e-6), high);
}

fn spark_g_rgb(hsv: vec3<f32>) -> vec3<f32> {
    let k = abs(fract(vec3<f32>(hsv.x) + vec3<f32>(1.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0;
    return hsv.z * mix(vec3<f32>(1.0), clamp(k, vec3<f32>(0.0), vec3<f32>(1.0)), hsv.y);
}

fn spark_g_adjust(rgb: vec3<f32>, hue: f32, saturation: f32, brightness: f32, contrast: f32) -> vec3<f32> {
    var hsv = spark_g_hsv(max(rgb, vec3<f32>(0.0)));
    hsv.x = fract(hsv.x + hue);
    hsv.y = clamp(hsv.y * saturation, 0.0, 1.0);
    let c = spark_g_rgb(hsv) * brightness;
    // Around middle gray.
    return max((c - 0.18) * contrast + 0.18, vec3<f32>(0.0));
}

fn spark_g_unit(v: vec3<f32>) -> vec3<f32> {
    return spark_g_unit_or(v, vec3<f32>(0.0, 1.0, 0.0));
}

// The normal of a surface raised by `h` (screen derivatives of the height).
fn spark_g_bump(h: f32, pos: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let px = dpdx(pos);
    let py = dpdy(pos);
    let rx = cross(py, n);
    let ry = cross(n, px);
    let det = dot(px, rx);
    let slope = sign(det) * (dpdx(h) * rx + dpdy(h) * ry);
    return spark_g_unit_or(abs(det) * n - slope, n);
}

// `other` where the vector has no direction. Scaled first: derivatives of a near surface are tiny.
fn spark_g_unit_or(v: vec3<f32>, other: vec3<f32>) -> vec3<f32> {
    let size = max(max(abs(v.x), abs(v.y)), abs(v.z));
    if (!(size > 1e-30)) {
        return other;
    }
    return normalize(v / size);
}

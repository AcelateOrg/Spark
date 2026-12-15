// Linear HDR colours. One shader shared by the sky plane, the sun and the planets;
// object.data.x picks the body. The patterns move in simulated time, not wall time.
fn grain(p: vec2<f32>) -> f32 {
    var a = fract(vec3<f32>(p.xyx) * vec3<f32>(0.1031, 0.1117, 0.0973));
    a += vec3<f32>(dot(a, a.yzx + vec3<f32>(33.33)));
    return fract((a.x + a.y) * a.z);
}

fn mist(p: vec2<f32>) -> f32 {
    let c = floor(p);
    let s = fract(p);
    let u = s * s * (3.0 - 2.0 * s);
    let low = mix(grain(c), grain(c + vec2<f32>(1, 0)), u.x);
    let high = mix(grain(c + vec2<f32>(0, 1)), grain(c + vec2<f32>(1, 1)), u.x);
    return mix(low, high, u.y);
}

fn dust(p: vec2<f32>) -> f32 {
    let q = vec2<f32>(p.x * 1.7 + p.y * 1.3, p.y * 1.7 - p.x * 1.3);
    return 0.55 * mist(p) + 0.28 * mist(q) + 0.12 * mist(p * 4.7) + 0.05 * mist(q * 5.3);
}

fn glints(p: vec2<f32>, scale: f32) -> f32 {
    let cell = floor(p * scale);
    let a = grain(cell);
    let d = (fract(p * scale) - vec2<f32>(0.16 + 0.68 * grain(cell + vec2<f32>(17.0)), 0.16 + 0.68 * grain(cell + vec2<f32>(39.0)))) / scale;
    let r = 0.003 + 0.012 * a * a;
    let spot = 1.0 - smoothstep(0.0, r * 1.8, length(d));
    let twinkle = max(0.0, 1.0 - min(abs(d.x), abs(d.y)) / 0.009) * max(0.0, 1.0 - length(d) / 0.085);
    return a * a * (spot + select(0.0, twinkle, a > 0.945));
}

fn nebula(p: vec2<f32>, t: f32, eclipse: f32) -> vec3<f32> {
    let q = vec2<f32>(p.x + t * 0.03, p.y - p.x * 0.42);
    let n = dust(q * vec2<f32>(0.47, 0.81));
    let veil = exp(-0.74 * abs(q.y + (n - 0.52) * 4.0));
    let pigment = mix(vec3<f32>(0.013, 0.119, 0.17), vec3<f32>(0.128, 0.045, 0.122), smoothstep(-1.5, 2.0, p.y));
    let stars = glints(p, 1.55) + glints(p + vec2<f32>(1.73, 1.22), 3.1) * 0.38;
    let dark = vec3<f32>(0.003, 0.008, 0.017);
    let light = pigment * (0.09 + n * n * 2.6 * veil) + vec3<f32>(0.78, 0.9, 1.05) * stars;
    // Cut a new set of warm diffraction rays through the blue dust only at alignment.
    let a = atan2(p.y, p.x + 0.00001);
    let r = length(p);
    let spokes = pow(abs(cos(a * 12.0 + t * 0.21)), 14.0) + pow(abs(cos(a * 5.0 - t * 0.13)), 26.0);
    let glow = vec3<f32>(1.0, 0.35, 0.065) * (0.47 + spokes * 2.3) * exp(-1.22 * r);
    let aurora = vec3<f32>(0.018, 0.13, 0.19) * (n + 0.24 * sin(2.4 * r - t)) * exp(-0.15 * r);
    return dark + (light + eclipse * (glow + aurora)) * (0.14 + 0.86 * smoothstep(-5.3, -2.4, p.x));
}

fn fragment(f: Fragment) -> vec4<f32> {
    let body = object.data.x;
    let t = frame.time.x;
    if body > 3.5 {
        return vec4<f32>(nebula(f.world_pos.xy, t, object.data.y), 1.0);
    }
    let n = normalize(f.normal);
    let rim = pow(1.0 - clamp(dot(n, normalize(frame.camera_pos.xyz - f.world_pos)), 0.0, 1.0), 2.5);
    let q = n.xy + vec2<f32>(t * 0.045, 0.12 * sin(n.x * 5.0 + n.z * 6.0 + t * 0.4));
    let swirls = dust(q * vec2<f32>(4.2, 8.0) + vec2<f32>(n.z * 2.3));
    if body < 0.5 {
        let plasma = dust(q * 11.0 + vec2<f32>(swirls * 2.8));
        let fire = mix(vec3<f32>(1.75, 0.13, 0.015), vec3<f32>(5.7, 2.65, 0.43),
                       smoothstep(0.22, 0.81, plasma + 0.33 * (swirls - 0.5)));
        return vec4<f32>(fire + rim * vec3<f32>(1.4, 0.8, 0.4), 1.0);
    }
    let latitude = n.y + 0.16 * n.x + 0.12 * swirls;
    let bands = 0.5 + 0.5 * sin(18.0 * latitude + 0.7 * sin(60.0 * latitude));
    var tint = mix(vec3<f32>(0.018, 0.14, 0.22), vec3<f32>(0.13, 0.93, 0.7), smoothstep(0.36, 0.59, swirls));
    if body > 2.5 {
        tint = mix(vec3<f32>(0.19, 0.10, 0.41), vec3<f32>(0.68, 0.45, 0.91), bands * 0.65 + swirls * 0.35);
    } else if body > 1.5 {
        tint = mix(vec3<f32>(0.57, 0.09, 0.026), vec3<f32>(1.0, 0.62, 0.29), bands * 0.55 + swirls * 0.45);
    }
    let to_sun = normalize(vec3<f32>(-f.world_pos.xy, 0.65));
    let phase = max(dot(n, to_sun), 0.0);
    let light = tint * (0.105 + phase * 1.55) + rim * vec3<f32>(0.37, 0.65, 0.92);
    return vec4<f32>(light, 1.0);
}

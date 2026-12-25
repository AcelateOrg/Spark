// The surface of `physics.water({ look = ... })` (see crates/spark-core/src/water.rs). spark_plain_depth
//
// The mesh is a disc around the camera whose cells grow with distance, so an ocean and a pool cost the same. The waves
// are those of `Water::height`: a boat rides exactly what is drawn. Small ripples only bend the light.

struct Params {
    area: vec4<f32>,     // min x, min z, max x, max z
    shape: vec4<f32>,    // level, amplitude, wavelength, speed
    heading: vec4<f32>,  // x, z of the main wave, time (s), foam
    tint: vec4<f32>,     // scattered color, ripples
    absorb: vec4<f32>,   // light lost per metre, unused
    drift: vec4<f32>,    // flow x, z; what to add to x, z where the waves are read (the origin of the world)
};

const WATER_IOR: f32 = 1.333;

struct WaterWave {
    height: f32,
    slope: vec2<f32>,
};

// `spacing` = distance between the points that sample the waves: a wave they cannot show is left out, not aliased.
fn water_wave(p: vec2<f32>, spacing: f32) -> WaterWave {
    var sizes = array<f32, 3>(0.6, 0.28, 0.12);
    var lengths = array<f32, 3>(1.0, 0.63, 0.41);
    var speeds = array<f32, 3>(1.0, 1.35, 1.8);
    var turns = array<f32, 3>(0.0, 0.6, -0.85);
    var out = WaterWave(0.0, vec2<f32>(0.0));
    for (var i = 0; i < 3; i = i + 1) {
        let c = cos(turns[i]);
        let s = sin(turns[i]);
        let dir = vec2<f32>(params.heading.x * c - params.heading.y * s, params.heading.x * s + params.heading.y * c);
        let len = params.shape.z * lengths[i];
        let k = 6.2831853 / len;
        let phase = k * (dot(dir, p + params.drift.zw) - params.shape.w * speeds[i] * params.heading.z);
        let a = params.shape.y * sizes[i] * (1.0 - smoothstep(0.2, 0.5, spacing / len));
        out.height = out.height + a * sin(phase);
        out.slope = out.slope + dir * (a * k * cos(phase));
    }
    return out;
}

fn vertex(v: VertexInput) -> Fragment {
    var f: Fragment;
    let radius = length(v.position.xz);
    let spacing = radius * 0.045;
    // A point far outside the water waits just past its edge; the pixels out there are dropped.
    let past = vec2<f32>(spacing * 1.5 + 0.05);
    let at = clamp(frame.camera_pos.xz + v.position.xz, params.area.xy - past, params.area.zw + past);
    let wave = water_wave(at, spacing);
    f.world_pos = vec3<f32>(at.x, params.shape.x + wave.height, at.y);
    f.clip = frame.view_proj * vec4<f32>(f.world_pos, 1.0);
    f.normal = vec3<f32>(0.0, 1.0, 0.0);
    f.uv = at;
    f.custom = vec4<f32>(0.0);
    f.tangent = vec4<f32>(1.0, 0.0, 0.0, 1.0);
    return f;
}

fn water_cell(i: vec2<f32>, period: f32) -> vec2<f32> {
    return i - period * floor(i / period);
}

fn water_hash(c: vec2<f32>) -> vec2<f32> {
    let q = vec2<u32>(vec2<i32>(c));
    let h = spark_pcg(q.x ^ spark_pcg(q.y));
    let a = f32(h & 65535u) * (6.2831853 / 65536.0);
    return vec2<f32>(cos(a), sin(a));
}

// Gradient noise that repeats after `period` cells: x = value, yz = its slope. The scales are chosen so that it repeats
// after 1024 m, a step of the world's origin.
fn water_noise(p: vec2<f32>, period: f32) -> vec3<f32> {
    let i = floor(p);
    let f = p - i;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let du = 30.0 * f * f * (f * (f - 2.0) + 1.0);
    let ga = water_hash(water_cell(i, period));
    let gb = water_hash(water_cell(i + vec2<f32>(1.0, 0.0), period));
    let gc = water_hash(water_cell(i + vec2<f32>(0.0, 1.0), period));
    let gd = water_hash(water_cell(i + vec2<f32>(1.0, 1.0), period));
    let a = dot(ga, f);
    let b = dot(gb, f - vec2<f32>(1.0, 0.0));
    let c = dot(gc, f - vec2<f32>(0.0, 1.0));
    let d = dot(gd, f - vec2<f32>(1.0, 1.0));
    let value = a + u.x * (b - a) + u.y * (c - a) + u.x * u.y * (a - b - c + d);
    let slope = ga + u.x * (gb - ga) + u.y * (gc - ga) + u.x * u.y * (ga - gb - gc + gd)
        + du * (u.yx * (a - b - c + d) + vec2<f32>(b, c) - a);
    return vec3<f32>(value, slope);
}

// The slope of the ripples: four layers running apart, each gone before it is smaller than a pixel.
fn water_ripples(p: vec2<f32>, pixel: f32) -> vec2<f32> {
    let t = params.heading.z;
    var slope = vec2<f32>(0.0);
    var periods = array<f32, 4>(461.0, 981.0, 2091.0, 4453.0);
    var size = 0.5;
    var turn = 0.4;
    for (var i = 0; i < 4; i = i + 1) {
        let dir = vec2<f32>(cos(turn), sin(turn));
        let scale = periods[i] / 1024.0;
        let fade = 1.0 - smoothstep(0.15, 0.6, pixel * scale);
        if (fade > 0.0) {
            slope = slope + water_noise((p - params.drift.xy * t) * scale + dir * t * (0.5 + 0.22 * f32(i)), periods[i]).yz * size * fade;
        }
        size = size * 0.72;
        turn = turn + 2.4;
    }
    return slope * 0.16 * params.tint.w;
}

fn water_background(px: vec2<f32>) -> f32 {
    let size = vec2<f32>(textureDimensions(spark_opaque_depth));
    return textureLoad(spark_opaque_depth, vec2<i32>(clamp(px, vec2<f32>(0.0), size - 1.0)), 0);
}

fn fragment(f: Fragment) -> vec4<f32> {
    let p = f.world_pos;
    let pixel = max(length(dpdx(p.xz)), length(dpdy(p.xz)));
    if (any(p.xz < params.area.xy) || any(p.xz > params.area.zw)) {
        discard;
    }
    let to_eye = frame.camera_pos.xyz - p;
    let dist = length(to_eye);
    let v = to_eye / dist;
    let wave = water_wave(p.xz, pixel);
    let slope = wave.slope + water_ripples(p.xz, pixel);
    let up = normalize(vec3<f32>(-slope.x, 1.0, -slope.y));
    let size = vec2<f32>(textureDimensions(spark_opaque_depth));
    let here = f.clip.xy;
    let glow = spark_water_glow(params.tint.rgb);
    // How far the picture behind the surface moves, in pixels: less for something far away.
    let bend = -(frame.view * vec4<f32>(up.x, 0.0, up.z, 0.0)).xy * vec2<f32>(1.0, -1.0) * size.y * 0.6 / max(dist, 1.0);

    if (v.y < 0.0 && frame.water_min.w > 0.5) {
        // From below: a round window to the sky, and past its rim the water mirrors itself.
        let through = refract(-v, -up, WATER_IOR);
        if (dot(through, through) < 0.5) {
            return vec4<f32>(glow, 1.0);
        }
        let uv = clamp((here + bend * 2.0) / size, vec2<f32>(0.0), vec2<f32>(1.0));
        let above = textureSampleLevel(spark_transmission_color, spark_sky_sampler, uv, 0.0).rgb;
        return vec4<f32>(mix(above, glow, spark_schlick(clamp(dot(through, up), 0.0, 1.0), WATER_IOR)), 1.0);
    }

    // Distance through the water along the view ray, from the depth of what lies behind the surface.
    let surface = spark_ssr_linear(f.clip.z);
    let per_depth = dist / max(surface, 1e-4);
    let straight = max(spark_ssr_linear(water_background(here)) - surface, 0.0) * per_depth;
    var px = here + bend * min(straight, 1.0);
    var thickness = (spark_ssr_linear(water_background(px)) - surface) * per_depth;
    if (thickness < 0.0) {
        // Something in front of the water: it must not smear into it.
        px = here;
        thickness = straight;
    }
    let behind = textureSampleLevel(spark_transmission_color, spark_sky_sampler, clamp(px / size, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let keep = exp(-params.absorb.rgb * thickness);
    let body = behind * keep + glow * (1.0 - keep);

    // Reflections: the slopes a pixel no longer shows make the mirror rougher instead.
    let cos_v = max(dot(up, v), 0.02);
    let rough = clamp(0.05 + 0.12 * smoothstep(0.02, 1.0, pixel) * params.tint.w, 0.05, 0.3);
    var r = reflect(-v, up);
    r.y = abs(r.y);
    var mirror = probe_specular(p, r, rough);
    let ssr = spark_seen_reflection(p, up, r, rough);
    mirror = mix(mirror, ssr.rgb, ssr.a);
    var rgb = mix(body, mirror, spark_schlick(cos_v, WATER_IOR));

    // Glints of the sun and the lamps.
    let sun_l = normalize(-frame.sun_dir.xyz);
    let shadow = sun_shadow(p, vec3<f32>(0.0, 1.0, 0.0));
    if (dot(up, sun_l) > 0.0) {
        rgb = rgb + pbr_direct(up, v, sun_l, frame.sun_color.rgb * shadow, vec3<f32>(0.0), 0.0, rough + 0.05);
    }
    let cluster = cluster_light_range(p);
    for (var k = 0u; k < cluster.y; k = k + 1u) {
        let li = lights[clusters[cluster.x + k]];
        let to_light = li.position.xyz - p;
        let far = length(to_light);
        let l = to_light / max(far, 1e-4);
        if (far >= li.position.w || dot(up, l) <= 0.0) {
            continue;
        }
        let x = far / li.position.w;
        var amount = pow(1.0 - x * x, 2.0) / (1.0 + 4.0 * x * x);
        if (li.color.w > 0.5 && li.color.w < 1.5) {
            amount = amount * smoothstep(li.direction.w, li.params.x, dot(-l, li.direction.xyz));
        }
        rgb = rgb + pbr_direct(up, v, l, li.color.rgb * amount, vec3<f32>(0.0), 0.0, rough + 0.1);
    }

    // Foam along the shore and on the steepest crests.
    if (params.heading.w > 0.0) {
        let t = params.heading.z;
        let deep = straight * abs(v.y);
        let q = p.xz - params.drift.xy * t;
        let pattern = 0.5 + 0.5 * water_noise(q * (1741.0 / 1024.0) + vec2<f32>(t * 0.21, -t * 0.13), 1741.0).x
            + 0.45 * water_noise(q * (4710.0 / 1024.0) - vec2<f32>(t * 0.3, t * 0.17), 4710.0).x;
        let wash = 0.35 + 0.12 * sin(t * 0.9 + (p.x + p.z) * (57.0 * 6.2831853 / 1024.0));
        var foam = 1.0 - smoothstep(0.0, wash, deep);
        let steep = params.shape.y * 6.2831853 / params.shape.z;
        let crest = wave.height / max(params.shape.y, 1e-3);
        foam = max(foam, smoothstep(0.45, 0.95, crest) * smoothstep(0.12, 0.45, steep) * 0.8);
        let cover = clamp(smoothstep(1.0 - foam, 1.25 - foam, pattern) * params.heading.w, 0.0, 1.0) * smoothstep(0.0, 0.02, foam);
        rgb = mix(rgb, lighting(p, up) * 0.85, cover * 0.9);
    }
    // No hard line where the ground comes out of the water.
    rgb = mix(textureSampleLevel(spark_transmission_color, spark_sky_sampler, here / size, 0.0).rgb, rgb, smoothstep(0.0, 0.04, straight));
    return vec4<f32>(apply_fog(rgb, p), 1.0);
}

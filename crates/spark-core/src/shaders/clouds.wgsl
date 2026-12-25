// ─── Drawing the clouds ────────────────────────────────────────

@group(1) @binding(5) var cloud_scene_depth: texture_depth_2d;
// The last picture (while a new one is made) or the finished one (while it is laid over the scene).
@group(1) @binding(6) var cloud_picture: texture_2d<f32>;
@group(1) @binding(7) var cloud_clamp: sampler;

// Pixels of the scene for each pixel of the clouds.
const CLOUD_SCALE: i32 = 2;

fn cloud_ray(uv: vec2<f32>) -> vec3<f32> {
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let at = (ndc + frame.proj[2].xy) / vec2<f32>(frame.proj[0][0], frame.proj[1][1]);
    return normalize((vec4<f32>(at, -1.0, 0.0) * frame.view).xyz);
}

// Distance to the solid scene along a ray; the sky is far away.
fn cloud_wall(raw: f32, dir: vec3<f32>) -> f32 {
    if (raw <= 0.0) {
        return 1e7;
    }
    let forward = -vec3<f32>(frame.view[0].z, frame.view[1].z, frame.view[2].z);
    return spark_ssr_linear(raw) / max(dot(dir, forward), 1e-3);
}

// The farthest scene point under a pixel of the clouds.
fn cloud_low_depth(px: vec2<i32>) -> f32 {
    let most = vec2<i32>(textureDimensions(cloud_scene_depth)) - vec2<i32>(1);
    var raw = 1.0;
    for (var i = 0; i < 4; i = i + 1) {
        let at = min(px * CLOUD_SCALE + vec2<i32>(i & 1, i >> 1u), most);
        raw = min(raw, textureLoad(cloud_scene_depth, at, 0));
    }
    return raw;
}

// Light scattered by `cos` = angle to the sun: forward for the silver edge, a little back. 1 = the same everywhere.
fn cloud_phase(cos: f32, wide: f32) -> f32 {
    let g = vec2<f32>(0.8, -0.25) * wide;
    let k = (vec2<f32>(1.0) - g * g) / pow(vec2<f32>(1.0) + g * g - 2.0 * g * cos, vec2<f32>(1.5));
    return mix(k.x, k.y, 0.5);
}

// Matter between a point and the sun.
fn cloud_shade(p: vec3<f32>, blur: f32) -> f32 {
    let to_sun = clouds_in.to_sun.xyz;
    var depth = 0.0;
    var step = (clouds_in.layer.y - clouds_in.layer.x) * 0.02;
    var t = step * 0.5;
    for (var i = 0; i < 6; i = i + 1) {
        depth = depth + cloud_density(p + to_sun * t, max(blur, step * 0.5), i < 2) * step;
        t = t + step * 1.45;
        step = step * 1.9;
    }
    return depth;
}

struct CloudOut {
    @location(0) picture: vec4<f32>, // rgb = light, a = share of the background covered
};

@fragment
fn cloud_fs(@builtin(position) at: vec4<f32>, @location(0) @interpolate(flat) round: u32) -> CloudOut {
    let px = vec2<i32>(at.xy);
    let size = vec2<f32>(textureDimensions(cloud_picture));
    // Another place inside the pixel every frame, spread evenly (the R2 sequence).
    let count = clouds_in.weather.w + f32(round);
    let dir = cloud_ray((floor(at.xy) + fract(vec2<f32>(0.5) + count * vec2<f32>(0.75487767, 0.56984029))) / size);
    // Width of a pixel a metre away.
    let wide = 2.0 / (frame.proj[1][1] * size.y);
    let span = cloud_span(dir);
    let reach = clouds_in.look.y;
    let start = span.x;
    let end = min(min(span.y, cloud_wall(cloud_low_depth(px), dir)), min(start + reach, reach * 1.5));
    var light = vec3<f32>(0.0);
    var clear = 1.0;
    var mean = 0.0;
    var weight = 0.0;
    if (end > start && start < reach) {
        let to_sun = clouds_in.to_sun.xyz;
        let cos = dot(dir, to_sun);
        // Many bounces inside a cloud, as three fainter and more even copies of the first.
        let phase = vec3<f32>(cloud_phase(cos, 1.0), cloud_phase(cos, 0.5) * 0.55, cloud_phase(cos, 0.2) * 0.35);
        let sun = clouds_in.sun_color.rgb * clouds_in.to_sun.w * clouds_in.look.w;
        let above = ambient_light(vec3<f32>(0.0, 1.0, 0.0));
        let below = ambient_light(vec3<f32>(0.0, -1.0, 0.0));
        let steps = clouds_in.look.z;
        // Steps grow with the distance; in clear air they are longer.
        let base = max((clouds_in.layer.y - clouds_in.layer.x) / steps * 1.6, min(end - start, reach) / (steps * 3.5));
        let noise = fract(52.9829189 * fract(0.06711056 * f32(px.x) + 0.00583715 * f32(px.y)) + count * 0.61803399);
        var step = base * (1.0 + start * 0.00004);
        var t = start + step * noise;
        var empty = 0;
        for (var i = 0; i < i32(steps) && t < end; i = i + 1) {
            let p = dir * t;
            let extinction = cloud_density(p, t * wide, true);
            if (extinction > 0.00001) {
                empty = 0;
                let depth = cloud_shade(p, t * wide);
                let reached = exp(-depth * vec3<f32>(1.0, 0.35, 0.09));
                let h = clamp((cloud_height(p) - clouds_in.layer.x) / (clouds_in.layer.y - clouds_in.layer.x), 0.0, 1.0);
                let sky = mix(below * 0.6, above, 0.35 + 0.65 * h) * clouds_in.look.w;
                let source = sun * dot(reached, phase) * 0.8 + sky;
                let through = exp(-extinction * step);
                light = light + clear * (1.0 - through) * source;
                let part = clear * (1.0 - through);
                mean = mean + t * part;
                weight = weight + part;
                clear = clear * through;
                if (clear < 0.01) {
                    clear = 0.0;
                    break;
                }
            } else {
                empty = empty + 1;
            }
            step = base * (1.0 + t * 0.00004) * select(1.0, 2.0, empty > 3);
            t = t + step;
        }
    }
    var covered = 1.0 - clear;
    if (weight > 0.0) {
        // Far clouds melt into the sky behind them.
        mean = mean / weight;
        let fade = 1.0 - smoothstep(reach * 0.35, reach, mean);
        light = light * fade;
        covered = covered * fade;
    } else {
        mean = clamp(start, 1000.0, reach);
    }
    var now = vec4<f32>(light, covered);
    if (round > 0u) {
        now = mix(now, textureLoad(cloud_picture, px, 0), f32(round) / f32(round + 1u));
    } else if (clouds_in.sun_color.w > 0.5) {
        let was = frame.prev_view_proj * vec4<f32>(frame.camera_pos.xyz + cloud_ray(at.xy / size) * mean - clouds_in.drift.xyz, 1.0);
        let ndc = was.xy / was.w;
        let old_uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        if (was.w > 0.0 && all(old_uv > vec2<f32>(0.0)) && all(old_uv < vec2<f32>(1.0))) {
            let old = textureSampleLevel(cloud_picture, cloud_clamp, old_uv, 0.0);
            // A place that a wall covered a moment ago has nothing to remember.
            let keep = clouds_in.drift.w * select(1.0, 0.5, abs(old.a - now.a) > 0.7);
            now = mix(now, old, keep);
        }
    }
    var out: CloudOut;
    out.picture = now;
    return out;
}

@fragment
fn cloud_over_fs(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let full = vec2<f32>(textureDimensions(cloud_scene_depth));
    let dir = cloud_ray(at.xy / full);
    let wall = cloud_wall(textureLoad(cloud_scene_depth, vec2<i32>(at.xy), 0), dir);
    let span = cloud_span(dir);
    if (span.y <= span.x || wall <= span.x) {
        discard;
    }
    let size = vec2<i32>(textureDimensions(cloud_picture));
    let low = at.xy / full * vec2<f32>(size) - 0.5;
    let base = vec2<i32>(floor(low));
    let f = low - floor(low);
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var i = 0; i < 4; i = i + 1) {
        let o = vec2<i32>(i & 1, i >> 1u);
        let px = clamp(base + o, vec2<i32>(0), size - vec2<i32>(1));
        let other = min(cloud_wall(cloud_low_depth(px), dir), 1e6);
        let mine = min(wall, 1e6);
        let share = mix(1.0 - f, f, vec2<f32>(o));
        // A neighbour that looks at something else says little about this pixel.
        let w = (share.x * share.y + 0.0001) / (0.02 + abs(other - mine) / max(other, mine));
        sum = sum + textureLoad(cloud_picture, px, 0) * w;
        total = total + w;
    }
    return max(sum / total, vec4<f32>(0.0));
}

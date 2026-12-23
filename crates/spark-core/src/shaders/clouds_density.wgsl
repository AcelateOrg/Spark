// ─── The shape of the clouds (see crates/spark-render/src/clouds.rs) ───

// Matches `CloudsUniform` in clouds.rs. Positions are relative to the camera: far from zero the noise stays precise.
struct Clouds {
    camera: vec4<f32>,       // xyz = camera, w = its height over the ground of the world (m)
    layer: vec4<f32>,        // bottom, top (m), coverage 0..1, extinction per metre
    look: vec4<f32>,         // detail 0..1, farthest distance (m), steps, brightness
    shape: vec4<f32>,        // xyz = place of the camera in the big noise (0..1), w = 1 / its size
    fine: vec4<f32>,         // the same for the small noise
    weather: vec4<f32>,      // xy = place of the camera on the weather map, z = 1 / its size, w = frame number
    to_sun: vec4<f32>,       // xyz, w = how much of the sun is over the horizon
    sun_color: vec4<f32>,    // rgb = color * intensity, w = 1 while there is a picture of the last frame
    shadow: vec4<f32>,       // xy = middle of the shadow map relative to the camera (m), z = its size (m), w = share of light it takes
    drift: vec4<f32>,        // xyz = how far the wind moved the clouds since the last frame (m), w = share of the last frame kept
};

@group(1) @binding(0) var<uniform> clouds_in: Clouds;
@group(1) @binding(1) var cloud_shape: texture_3d<f32>;
@group(1) @binding(2) var cloud_fine: texture_3d<f32>;
@group(1) @binding(3) var cloud_weather: texture_2d<f32>;
@group(1) @binding(4) var cloud_repeat: sampler;

const CLOUD_PLANET: f32 = 6360000.0;

fn cloud_remap(x: f32, low: f32) -> f32 {
    return clamp((x - low) / max(1.0 - low, 1e-4), 0.0, 1.0);
}

// Height over the ground of a point given relative to the camera, on a round world.
fn cloud_height(p: vec3<f32>) -> f32 {
    return clouds_in.camera.w + p.y + dot(p.xz, p.xz) / (2.0 * CLOUD_PLANET);
}

// The level of a noise texture without detail smaller than `blur` metres.
fn cloud_level(per_metre: f32, texels: u32, blur: f32) -> f32 {
    return max(log2(max(blur * per_metre * f32(texels), 1e-6)), 0.0);
}

// Extinction per metre at a point relative to the camera. `fine` adds the small noise that frays the edges.
fn cloud_density(p: vec3<f32>, blur: f32, fine: bool) -> f32 {
    let bottom = clouds_in.layer.x;
    let h = (cloud_height(p) - bottom) / (clouds_in.layer.y - bottom);
    if (h <= 0.0 || h >= 1.0) {
        return 0.0;
    }
    let weather = textureSampleLevel(cloud_weather, cloud_repeat, clouds_in.weather.xy + p.xz * clouds_in.weather.z, 0.0).rg;
    // The map is even: this share of it is over the edge.
    let edge = mix(1.0, -0.4, clouds_in.layer.z);
    let cover = clamp((weather.r - edge) / 0.4, 0.0, 1.0);
    if (cover <= 0.0) {
        return 0.0;
    }
    // Thin clouds stay low, thick ones grow tall.
    let tall = mix(0.3, 1.0, clamp(weather.g * 0.6 + cover * 0.6 - 0.1, 0.0, 1.0));
    let profile = smoothstep(0.0, 0.08, h) * (1.0 - smoothstep(tall * 0.45, tall, h));
    if (profile <= 0.0) {
        return 0.0;
    }
    let noise = textureSampleLevel(cloud_shape, cloud_repeat, clouds_in.shape.xyz + p * clouds_in.shape.w, cloud_level(clouds_in.shape.w, textureDimensions(cloud_shape).x, blur)).r;
    var d = cloud_remap(noise * profile, 1.0 - cover * 0.85) * cover;
    if (fine && d > 0.0) {
        let small = textureSampleLevel(cloud_fine, cloud_repeat, clouds_in.fine.xyz + p * clouds_in.fine.w, cloud_level(clouds_in.fine.w, textureDimensions(cloud_fine).x, blur)).r;
        // Wisps at the bottom, billows above.
        let bite = mix(small, 1.0 - small, clamp(h * 6.0, 0.0, 1.0));
        d = cloud_remap(d, bite * 0.45 * clouds_in.look.x * (1.0 - d));
    }
    return min(d * 3.0, 1.0) * mix(0.5, 1.0, h) * clouds_in.layer.w;
}

// Distances along a ray from the camera to where it enters and leaves the layer; `y <= x` = never.
fn cloud_span(dir: vec3<f32>) -> vec2<f32> {
    let h = clouds_in.camera.w;
    let b = (CLOUD_PLANET + h) * dir.y;
    // (h + R)^2 - (H + R)^2 without the loss of taking two big squares from each other.
    let c = (vec2<f32>(h) - clouds_in.layer.xy) * (vec2<f32>(h) + clouds_in.layer.xy + 2.0 * CLOUD_PLANET);
    let disc = vec2<f32>(b * b) - c;
    let root = sqrt(max(disc, vec2<f32>(0.0)));
    // Both roots of t^2 + 2bt + c, each in its stable form.
    let q = select(vec2<f32>(-b) + root, vec2<f32>(-b) - root, b > 0.0);
    let safe = select(q, vec2<f32>(1e-3), abs(q) < vec2<f32>(1e-3));
    let near = min(q, c / safe);
    let far = max(q, c / safe);
    let ground = h * (h + 2.0 * CLOUD_PLANET);
    let hits_ground = dir.y < 0.0 && b * b > ground && h < clouds_in.layer.x;
    if (disc.y <= 0.0 || far.y <= 0.0 || hits_ground) {
        return vec2<f32>(0.0);
    }
    if (h < clouds_in.layer.x) {
        return vec2<f32>(far.x, far.y);
    }
    let enter = max(near.y, 0.0);
    if (disc.x > 0.0 && near.x > 0.0) {
        return vec2<f32>(enter, near.x);
    }
    return vec2<f32>(enter, far.y);
}

struct CloudVertex {
    @builtin(position) at: vec4<f32>,
    // Without an older picture the first one is drawn several times and averaged.
    @location(0) @interpolate(flat) round: u32,
};

@vertex
fn cloud_vs(@builtin(vertex_index) i: u32, @builtin(instance_index) round: u32) -> CloudVertex {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: CloudVertex;
    out.at = vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
    out.round = round;
    return out;
}

// Lens flare: what bright spots do inside a camera lens. The bright parts of the image are mirrored through the middle
// of the screen as ghosts and stretched into a ring.
//   flare_bright  full-res image -> quarter-res bright parts
//   flare_ghosts  bright parts -> ghosts and halo, with the colors split
//   spark_fs      texture1 (the image so far) + the ghosts

struct Params {
    // Brightness of the flare.
    strength: f32,
    // Brightness where it starts (linear, the HDR scene goes above 1).
    threshold: f32,
    // Number of ghosts.
    ghosts: f32,
    // Distance between them, as a part of the way to the middle of the screen.
    spacing: f32,
    // Radius of the ring, as a part of the screen height (0 = no ring).
    halo: f32,
    // How far red and blue drift apart (0 = not).
    dispersion: f32,
    tint: vec3<f32>,
}

@fragment
fn flare_bright(p: PostInput) -> @location(0) vec4<f32> {
    let d = 1.0 / input_size();
    let c = (input_color(p.uv + vec2<f32>(-d.x, -d.y)).rgb
        + input_color(p.uv + vec2<f32>(d.x, -d.y)).rgb
        + input_color(p.uv + vec2<f32>(-d.x, d.y)).rgb
        + input_color(p.uv + vec2<f32>(d.x, d.y)).rgb) * 0.25;
    let luma = max(max(c.r, c.g), c.b);
    // Capped: one tiny white-hot pixel must not flash over the whole screen, and a huge one must not drown it.
    let over = max(luma - params.threshold, 0.0);
    return vec4<f32>(c / max(luma, 1e-4) * over / (1.0 + over * 0.25), 1.0);
}

// The bright parts around `uv`, averaged over a small disk; red and blue taken a little further along `split`.
fn flare_sample(uv: vec2<f32>, split: vec2<f32>, radius: f32) -> vec3<f32> {
    let aspect = vec2<f32>(input_size().y / input_size().x, 1.0);
    var sum = vec3<f32>(0.0);
    for (var i = 0u; i < 20u; i = i + 1u) {
        let r = sqrt((f32(i) + 0.5) / 20.0) * radius;
        let a = f32(i) * 2.3999632;
        let at = uv + vec2<f32>(cos(a), sin(a)) * r * aspect;
        sum = sum + vec3<f32>(
            textureSampleLevel(input_texture, linear_sampler, at + split, 0.0).r,
            textureSampleLevel(input_texture, linear_sampler, at, 0.0).g,
            textureSampleLevel(input_texture, linear_sampler, at - split, 0.0).b,
        );
    }
    return sum / 20.0;
}

// Fades to nothing at the border of the screen: a lamp leaving it must not cut its ghosts off.
fn flare_edge(uv: vec2<f32>) -> f32 {
    let d = min(uv, vec2<f32>(1.0) - uv);
    return smoothstep(0.0, 0.12, min(d.x, d.y));
}

@fragment
fn flare_ghosts(p: PostInput) -> @location(0) vec4<f32> {
    let mirrored = vec2<f32>(1.0) - p.uv;
    let to_center = vec2<f32>(0.5) - mirrored;
    let direction = to_center / max(length(to_center), 1e-4);
    let split = direction * params.dispersion * 0.01;
    var rgb = vec3<f32>(0.0);
    let count = u32(clamp(params.ghosts, 0.0, 12.0));
    for (var i = 0u; i < count; i = i + 1u) {
        let uv = mirrored + to_center * params.spacing * f32(i);
        if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) {
            continue;
        }
        // Ghosts alternate between small sharp and wide soft ones.
        let radius = 0.012 + 0.018 * f32(i % 3u);
        rgb = rgb + flare_sample(uv, split, radius) * flare_edge(uv) / (1.0 + 0.5 * f32(i));
    }
    if (params.halo > 0.0) {
        let aspect = vec2<f32>(input_size().x / input_size().y, 1.0);
        let round = to_center * aspect;
        let ring = round / max(length(round), 1e-4) * params.halo / aspect;
        let uv = mirrored + ring;
        if (all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0))) {
            rgb = rgb + flare_sample(uv, split * 2.0, 0.02) * flare_edge(uv);
        }
    }
    return vec4<f32>(rgb * params.tint, 1.0);
}

fn post(p: PostInput) -> vec4<f32> {
    let src = textureSampleLevel(texture1, linear_sampler, p.uv, 0.0);
    let flare = max(textureSampleLevel(input_texture, linear_sampler, p.uv, 0.0).rgb, vec3<f32>(0.0));
    return vec4<f32>(src.rgb + flare * params.strength, src.a);
}

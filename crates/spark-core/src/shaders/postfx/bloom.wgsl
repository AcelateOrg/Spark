// Bloom: soft threshold + separable blur at half resolution, composited at full resolution.
//
// The renderer runs three entry points of this module as a small chain (the graph expands the
// `bloom` node, see docs/SPARK_SHADERS.md):
//   bloom_prefilter  full-res image -> half-res bright image (4 bilinear taps, one per 2x2 pixel)
//   bloom_blur       one separable Gaussian pass; `pass_info.input_size.zw` is the direction
//                    (normalised, one axis on the desktop profile) and `pass_info.output_size.z`
//                    is the tap count. Two of these give a wide halo for the cost of a half-res pass.
//   spark_fs (post)  texture1 (the image so far) + input (the blurred bright image) * strength,
//                    at full resolution.
//
// The radius is in source pixels (full resolution); the blur runs at half resolution, so it uses
// `radius * 0.5` texels. Halving the size before the blur is what lets a wide radius stay cheap.

struct Params {
    // Luminance (max channel) where bloom starts. With a soft knee the ramp spans
    // [threshold - knee, threshold + knee], so this is the middle of the transition.
    threshold: f32,
    // Soft knee width; 0 makes a hard cutoff.
    knee: f32,
    // Blended bloom intensity in the composite.
    strength: f32,
    // Blur radius in full-resolution pixels.
    radius: f32,
}

// Soft-knee bright pass (the quadratic knee of Unity / Unreal). Below `threshold - knee` the
// weight is 0, above `threshold + knee` it is `(luma - threshold) / luma` (the energy over the
// threshold), and the quadratic in between is continuous with both ends.
fn bloom_bright(c: vec3<f32>) -> vec3<f32> {
    let luma = max(max(c.r, c.g), c.b);
    let knee = max(params.knee, 0.0001);
    let rq = clamp(luma - params.threshold + knee, 0.0, 2.0 * knee);
    let w = max(rq * rq / (4.0 * knee), luma - params.threshold) / max(luma, 0.0001);
    return c * max(w, 0.0);
}

@fragment
fn bloom_prefilter(p: PostInput) -> @location(0) vec4<f32> {
    // Half a source texel from the centre: four bilinear taps cover the 2x2 block this
    // half-resolution pixel stands for.
    let d = 0.5 / input_size();
    let c = (input_color(p.uv + vec2<f32>(-d.x, -d.y)).rgb
        + input_color(p.uv + vec2<f32>(d.x, -d.y)).rgb
        + input_color(p.uv + vec2<f32>(-d.x, d.y)).rgb
        + input_color(p.uv + vec2<f32>(d.x, d.y)).rgb) * 0.25;
    return vec4<f32>(bloom_bright(c), 1.0);
}

@fragment
fn bloom_blur(p: PostInput) -> @location(0) vec4<f32> {
    let texel = 1.0 / input_size();
    let dir = pass_info.input_size.zw;
    let taps = u32(max(pass_info.output_size.z, 1.0));
    let step = texel * dir;
    // Gaussian sigma from the requested radius; the half-resolution pass uses half the radius.
    let sigma = max(params.radius * 0.5, 0.5);
    var sum = textureSampleLevel(input_texture, input_sampler, p.uv, 0.0).rgb;
    var wsum = 1.0;
    for (var i = 1u; i < taps; i = i + 1u) {
        let f = f32(i);
        let w = exp(-(f * f) / (2.0 * sigma * sigma));
        let a = textureSampleLevel(input_texture, input_sampler, p.uv + step * f, 0.0).rgb;
        let b = textureSampleLevel(input_texture, input_sampler, p.uv - step * f, 0.0).rgb;
        sum = sum + (a + b) * w;
        wsum = wsum + 2.0 * w;
    }
    return vec4<f32>(sum / wsum, 1.0);
}

fn post(p: PostInput) -> vec4<f32> {
    // `texture1` is the image so far; `input_texture` is the last (half-resolution) blur.
    let src = textureSampleLevel(texture1, linear_sampler, p.uv, 0.0);
    let bloom = max(textureSampleLevel(input_texture, linear_sampler, p.uv, 0.0).rgb, vec3<f32>(0.0));
    return vec4<f32>(src.rgb + bloom * params.strength, src.a);
}

// Color table: replaces every displayable color with the one the table holds for it. The table is a strip of N slices of
// N x N pixels: red to the right, green down, blue from slice to slice. Runs after tonemapping, on display colors.

struct Params {
    // 0 = the image as it is, 1 = the table's colors.
    strength: f32,
}

fn lut_slice(c: vec3<f32>, slice: f32, n: f32) -> vec3<f32> {
    // Half a texel from the border of the slice, so filtering never reaches the next one.
    let uv = vec2<f32>((slice * n + 0.5 + c.r * (n - 1.0)) / (n * n), (0.5 + c.g * (n - 1.0)) / n);
    return textureSampleLevel(texture1, linear_sampler, uv, 0.0).rgb;
}

fn post(p: PostInput) -> vec4<f32> {
    let src = input_color(p.uv);
    // A table knows colors up to white. A brighter one keeps its brightness and takes the color of the table.
    let over = select(1.0, max(1.0, max(src.r, max(src.g, src.b))), headroom() > 1.0);
    let c = linear_to_srgb(clamp(src.rgb / over, vec3<f32>(0.0), vec3<f32>(1.0)));
    let n = f32(textureDimensions(texture1).y);
    if (n < 2.0) {
        return src;
    }
    let b = c.b * (n - 1.0);
    let low = floor(b);
    let graded = mix(lut_slice(c, low, n), lut_slice(c, min(low + 1.0, n - 1.0), n), b - low) * over;
    return vec4<f32>(mix(src.rgb, graded, params.strength), src.a);
}

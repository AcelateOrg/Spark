// Tonemapping post-effect.
//
// Applied to the linear HDR image after exposure (exposure lives in color grading, which runs before
// this pass). Output is linear display-referred; the final target is sRGB, so the hardware encodes
// it once on write.
//
// mode 0 = ACES (the fitted RRT + ODT curve of Stephen Hill, with the ACEScg input and output
//          matrices — not the single-polynomial approximation that is often mislabelled ACES),
// mode 1 = Reinhard, mode 2 = Hejl.
//
// ACES is the recommended choice for a lit scene; Off stays the default so an existing project keeps
// its current look until it opts in with `graphics.tonemap = "aces"`.

struct Params {
    mode: u32,
}

// The RRT + ODT fit: values above 1 roll off to 1 instead of clipping, and the toe keeps black at 0.
fn aces_rrt_odt(v: vec3<f32>) -> vec3<f32> {
    let a = v * (v + 0.0245786) - 0.000090537;
    let b = v * (0.983729 * v + 0.4329510) + 0.238081;
    return a / b;
}

// ACES fitted (Hill). The input matrix converts linear sRGB to the ACEScg working space and the
// output matrix brings the graded result back; skipping them (the common shortcut) shifts hues.
fn tonemap_aces(c: vec3<f32>) -> vec3<f32> {
    let acescg = mat3x3<f32>(
        vec3<f32>(0.59719, 0.07600, 0.02840),
        vec3<f32>(0.35458, 0.90834, 0.13383),
        vec3<f32>(0.04823, 0.01566, 0.83777),
    ) * c;
    let graded = mat3x3<f32>(
        vec3<f32>(1.60475, -0.10208, -0.00327),
        vec3<f32>(-0.53108, 1.10813, -0.07276),
        vec3<f32>(-0.07367, -0.00605, 1.07602),
    ) * aces_rrt_odt(acescg);
    return clamp(graded, vec3<f32>(0.0), vec3<f32>(1.0));
}

// Reinhard tonemap — simple, tends to desaturate highlights.
fn tonemap_reinhard(c: vec3<f32>) -> vec3<f32> {
    return c / (1.0 + c);
}

// Hejl 2015 tonemap — preserves saturation well in highlights.
fn tonemap_hejl(c: vec3<f32>) -> vec3<f32> {
    let x = max(vec3<f32>(0.0), c - 0.004);
    return (x * (6.2 * x + 0.5)) / (x * (6.2 * x + 1.7) + 0.06);
}

fn curve(c: vec3<f32>) -> vec3<f32> {
    switch params.mode {
        case 1u: { return tonemap_reinhard(c); }
        case 2u: { return tonemap_hejl(c); }
        default: { return tonemap_aces(c); }
    }
}

fn post(p: PostInput) -> vec4<f32> {
    let color = input_color(p.uv);
    var mapped = curve(color.rgb);
    let room = headroom();
    if (room > 1.0) {
        // The same curve stretched to the brightest value of the screen. Dark and middle tones keep the plain curve,
        // so the picture looks the same except that highlights have somewhere to go.
        mapped = max(mapped, curve(color.rgb / room) * room);
    }
    return vec4<f32>(mapped, color.a);
}

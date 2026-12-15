// Meters one frame for automatic exposure (see `exposure.rs`).
//
// The pass draws a fullscreen triangle into a 1x1 Rgba32Float target, so exactly one fragment runs.
// It takes a 16 x 16 stratified set of texels, takes the luminance of each and writes the mean of
// their log2 values: the geometric mean of the frame's luminance, the classic key for eye adaptation.
// Taking the log first means one bright light cannot outvote the whole dark room around it.
@group(0) @binding(0) var scene_color: texture_2d<f32>;

// Taps per axis. 256 taps is plenty for a stable average and cheap at any resolution.
const TAPS: u32 = 16u;
// Luminance floor before log2: log2(0) is -inf, and a pure black scene would poison the average.
const LUMINANCE_FLOOR: f32 = 1e-5;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    let size = max(vec2<u32>(textureDimensions(scene_color, 0)), vec2<u32>(1u));
    var sum = 0.0;
    for (var ty = 0u; ty < TAPS; ty = ty + 1u) {
        for (var tx = 0u; tx < TAPS; tx = tx + 1u) {
            // Centre of tap (tx, ty): a stratified grid over the whole frame.
            let px = min((tx * size.x + TAPS / 2u) / TAPS, size.x - 1u);
            let py = min((ty * size.y + TAPS / 2u) / TAPS, size.y - 1u);
            let c = textureLoad(scene_color, vec2<i32>(i32(px), i32(py)), 0);
            let luma = dot(c.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
            sum = sum + log2(max(luma, LUMINANCE_FLOOR));
        }
    }
    return vec4<f32>(sum / f32(TAPS * TAPS), 0.0, 0.0, 1.0);
}

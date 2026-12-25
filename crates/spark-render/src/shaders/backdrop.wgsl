// Blur of the picture behind a translucent panel: a dual filter (Kawase, as in Marius Bjorge's "Bandwidth-efficient
// rendering"). Every step down halves the picture, every step up doubles it; the offset widens the taps between two
// powers of two, so the blur grows smoothly with its radius.

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) offset: f32,
};

// The instance number carries the offset in 1/256: a step then needs no buffer of its own.
@vertex
fn vs_main(@builtin(vertex_index) index: u32, @builtin(instance_index) offset: u32) -> VsOut {
    let p = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: VsOut;
    out.clip = vec4<f32>(p * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.uv = p;
    out.offset = f32(offset) / 256.0;
    return out;
}

fn tap(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(source, source_sampler, uv, 0.0).rgb;
}

@fragment
fn fs_down(in: VsOut) -> @location(0) vec4<f32> {
    let h = 0.5 * in.offset / vec2<f32>(textureDimensions(source));
    let sum = tap(in.uv) * 4.0 + tap(in.uv - h) + tap(in.uv + h) + tap(in.uv + vec2<f32>(h.x, -h.y)) + tap(in.uv - vec2<f32>(h.x, -h.y));
    return vec4<f32>(sum / 8.0, 1.0);
}

@fragment
fn fs_up(in: VsOut) -> @location(0) vec4<f32> {
    let h = 0.5 * in.offset / vec2<f32>(textureDimensions(source));
    var sum = tap(in.uv + vec2<f32>(-h.x * 2.0, 0.0)) + tap(in.uv + vec2<f32>(h.x * 2.0, 0.0));
    sum += tap(in.uv + vec2<f32>(0.0, -h.y * 2.0)) + tap(in.uv + vec2<f32>(0.0, h.y * 2.0));
    sum += (tap(in.uv + vec2<f32>(-h.x, h.y)) + tap(in.uv + h)) * 2.0;
    sum += (tap(in.uv + vec2<f32>(h.x, -h.y)) + tap(in.uv - h)) * 2.0;
    return vec4<f32>(sum / 12.0, 1.0);
}

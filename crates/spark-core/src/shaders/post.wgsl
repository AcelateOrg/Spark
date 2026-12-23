
struct PassInfo {
    input_size: vec4<f32>,   // xy = input image size in pixels
    output_size: vec4<f32>,  // xy = this pass's output size in pixels, w = 1 on the stage that writes the screen
    display: vec4<f32>,      // x = how many times brighter than white the screen can be, 1 without HDR
};

@group(0) @binding(1) var input_texture: texture_2d<f32>;
@group(0) @binding(2) var input_sampler: sampler;
@group(0) @binding(3) var depth_texture: texture_depth_2d;
@group(0) @binding(4) var<uniform> pass_info: PassInfo;
@group(1) @binding(0) var<uniform> params: Params;
@group(1) @binding(1) var texture1: texture_2d<f32>;
@group(1) @binding(2) var texture2: texture_2d<f32>;
@group(1) @binding(3) var linear_sampler: sampler;
@group(1) @binding(4) var nearest_sampler: sampler;
@group(1) @binding(5) var<storage, read> buffer1: array<vec4<f32>>;
@group(1) @binding(6) var<storage, read> buffer2: array<vec4<f32>>;

struct PostInput {
    @builtin(position) position: vec4<f32>,  // output pixel position
    @location(0) uv: vec2<f32>,              // 0..1, top-left = (0, 0)
};

fn input_size() -> vec2<f32> {
    return pass_info.input_size.xy;
}

fn output_size() -> vec2<f32> {
    return pass_info.output_size.xy;
}

// How many times brighter than white the screen can be: 1 without graphics.hdr. An effect that cuts at 1 cuts here.
fn headroom() -> f32 {
    return max(pass_info.display.x, 1.0);
}

// The image so far (3D scene + 2D scene layer + earlier passes), linear rgb. Uses graphics.upscale filtering.
fn input_color(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(input_texture, input_sampler, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
}

// The depth buffer value at uv as stored: reversed, 1 = near plane, 0 = far plane / sky. Use this (not
// `1 - scene_depth`) to rebuild positions: reversed-Z keeps its precision only until it is flipped.
fn raw_depth(uv: vec2<f32>) -> f32 {
    let size = vec2<i32>(textureDimensions(depth_texture));
    let p = clamp(vec2<i32>(uv * vec2<f32>(size)), vec2<i32>(0), size - vec2<i32>(1));
    return textureLoad(depth_texture, p, 0);
}

// Depth at uv as 0 = near plane, 1 = far plane / sky (for comparisons and "is this sky" tests).
fn scene_depth(uv: vec2<f32>) -> f32 {
    return 1.0 - raw_depth(uv);
}

// Distance from the camera plane in meters at uv, computed from the reversed value so a far surface keeps its
// precision (flipping first rounds a distant floor into rows of identical depths).
fn linear_depth(uv: vec2<f32>) -> f32 {
    let near = frame.camera.x;
    let far = frame.camera.y;
    let raw = raw_depth(uv);
    if (frame.proj[3][3] > 0.5) {  // orthographic camera: depth is linear
        return far - raw * (far - near);
    }
    return far * near / (near + raw * (far - near));
}

@vertex
fn spark_vs(@builtin(vertex_index) i: u32) -> PostInput {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: PostInput;
    out.position = vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.uv = uv;
    return out;
}

@fragment
fn spark_fs(p: PostInput) -> @location(0) vec4<f32> {
    let c = post(p);
    if (pass_info.output_size.w < 0.5) {
        return c;
    }
    if (pass_info.display.x > 1.0) {
        return vec4<f32>(clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(pass_info.display.x)), c.a);
    }
    // The stage that writes the 8-bit screen: a triangular dither of one display step, so smooth gradients (sky, fog,
    // a dark wall) do not band. Only here, so an intermediate pass never quantizes noise twice.
    let px = vec2<u32>(p.position.xy);
    let n = spark_hash3u(px.x, px.y, 0u) - spark_hash3u(px.x, px.y, 1u);
    let display = linear_to_srgb(clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0))) + vec3<f32>(n / 255.0);
    return vec4<f32>(srgb_to_linear(clamp(display, vec3<f32>(0.0), vec3<f32>(1.0))), c.a);
}

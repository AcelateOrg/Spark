
// ================= Spark prelude (added by the engine after your code) =================
// Everything below is available in every Spark shader. See docs/SPARK_SHADERS.md.

struct Light {
    position: vec4<f32>,   // xyz = world position, w = range
    color: vec4<f32>,      // rgb = linear color * intensity, w = 0 for points, 1 for spots, 2 for rectangles
    direction: vec4<f32>,  // xyz = direction, w = cos(outer half angle)
    params: vec4<f32>,     // x = cos(inner half angle), y = first shadow face + 1 (0 = no shadow map, see `light_shadow`), z = 1 for a cube
    right: vec4<f32>,      // xyz = the light's X axis, w = half width of a rectangle (m)
    extra: vec4<u32>,      // render layers, cookie image + 1, profile image + 1, bits of a rectangle's half height
};

struct Frame {
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,  // xyz
    camera: vec4<f32>,      // near, far, vertical fov (radians), aspect
    screen: vec4<f32>,      // scene width, scene height, output width, output height (pixels)
    time: vec4<f32>,        // seconds (game time), dt, seconds (real time, ignores time.scale), frame number
    sun_dir: vec4<f32>,     // xyz = direction the light travels, w = the render layers it lights
    sun_color: vec4<f32>,   // rgb = linear color * intensity
    ambient: vec4<f32>,     // rgb, linear
    fog_color: vec4<f32>,   // rgb, linear
    fog: vec4<f32>,         // near, far, enabled (0 / 1), volumetric sun scattering strength (0 = off)
    light_count: vec4<u32>, // x = lights (binding 6), y = decals (13), z = reflection probes (18 / 19), w = local GI boxes (20)
    shadow_view_proj: mat4x4<f32>, // world -> sun shadow map clip space
    shadow: vec4<f32>,      // enabled (0 / 1), 1 / map size, normal offset (m), shadow distance (m)
    prev_view_proj: mat4x4<f32>, // view_proj of the previous frame (camera motion blur, reprojection)
    history_shift: vec4<f32>, // xy = clip translation from prev_view_proj to the matrix the history was drawn with, zw = jitter of this frame (clip space)
    sky_top: vec4<f32>,     // rgb, linear
    sky_bottom: vec4<f32>,  // rgb, linear
    sky: vec4<f32>,         // enabled (0 / 1), cubemap blend (0 = no cubemap), lighting strength, cubemap mip count
    light_shadow: vec4<f32>, // lamp shadow maps: enabled (0 / 1), y = size of a texture footprint (below 1 when the image is upscaled), soft (12 taps) / 4 taps
    shadow_cascades: array<mat4x4<f32>, 4>, // world -> clip of each cascade of the sun shadow map (the first = shadow_view_proj)
    shadow_splits: vec4<f32>, // view depth where each cascade ends
    shadow_offsets: vec4<f32>, // normal offset of each cascade (m)
    shadow_count: vec4<u32>, // x = cascades
    ibl: vec4<f32>,         // x = prefiltered specular mip count (0 = no image-based lighting maps), y = SSR strength, z = SSR march distance (m), w = debug view (DebugView index, 0 = off)
    gi: vec4<f32>,          // x = screen-space GI strength (0 = off), y = GI ray length (m), z = contact shadows, w = their length (m)
    fog_height: vec4<f32>,  // x = height fog falloff per metre (0 = uniform fog), y = height of full fog (m),
                            // z = automatic-exposure multiplier (2^EV, 1 when off), w = number of local fog zones
    probes: vec4<f32>,      // xyz = min corner of the irradiance probe grid (m), w = its strength (0 = off)
    probes_info: vec4<f32>, // xyz = number of probes per axis, w = distance between probes (m)
    water_min: vec4<f32>,   // the nearest drawn water volume (see `water.rs`): min corner, w = 1 with the camera in it
    water_max: vec4<f32>,   // max corner (y = its surface), w = its clock (s)
    water_color: vec4<f32>, // rgb = color of deep water, w = caustics (0 = off)
    water_absorb: vec4<f32>, // rgb = light lost per metre, w = 1 while there is such a volume
    clouds: vec4<f32>,      // shadow of the clouds: xy = middle of its map (x and z, m), z = 1 / its size, w = strength (0 = off)
    clouds_layer: vec4<f32>, // x = lower side of the clouds (m), y = upper side
};

@group(0) @binding(0) var<uniform> frame: Frame;

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((max(c, vec3<f32>(0.0)) + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// PCG integer hash (Jarzynski & Olano 2020). Engine noise uses it instead of fract(sin(x) * 43758): that one loses f32
// precision once x reaches the thousands (pixel coordinates, frame numbers) and turns into bands and stripes.
fn spark_pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// 0..1 from three integers (a pixel and a frame, or a salt).
fn spark_hash3u(a: u32, b: u32, c: u32) -> f32 {
    return f32(spark_pcg(a + spark_pcg(b + spark_pcg(c)))) / 4294967295.0;
}

// 0..1 from a world position (its exact bits) and a salt: stable for a point, different between neighbours.
fn spark_hash_world(p: vec3<f32>, salt: u32) -> f32 {
    let b = bitcast<vec3<u32>>(p);
    return f32(spark_pcg(b.x ^ spark_pcg(b.y ^ spark_pcg(b.z ^ salt)))) / 4294967295.0;
}

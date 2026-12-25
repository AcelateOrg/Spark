// The last step to a window with HDR: from "1 is white" to the light of this monitor.

@group(0) @binding(0) var picture: texture_2d<f32>;
// x = what white is in the units of the window, y = the brightest value the monitor can show, white = 1.
@group(0) @binding(1) var<uniform> level: vec4<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32((i << 1u) & 2u) * 2.0 - 1.0, 1.0 - f32(i & 2u) * 2.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let light = textureLoad(picture, vec2<i32>(at.xy), 0).rgb;
    return vec4<f32>(clamp(light, vec3<f32>(0.0), vec3<f32>(level.y)) * level.x, 1.0);
}

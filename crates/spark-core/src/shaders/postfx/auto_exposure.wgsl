// Automatic exposure (eye adaptation): scales the linear scene by the metered multiplier.
//
// The renderer meters the frame on the GPU as the geometric mean of its luminance (see
// `spark-render/src/shaders/exposure.wgsl`), adapts the EV on the CPU at the speed of the settings and
// writes `2^EV` into `frame.fog_height.z`. This pass applies it in linear light, before color grading
// and tonemapping. With auto exposure off the pass is not scheduled at all and the multiplier is 1.

fn post(p: PostInput) -> vec4<f32> {
    let c = input_color(p.uv);
    return vec4<f32>(c.rgb * frame.fog_height.z, c.a);
}

// The depth pyramid of virtual geometry: every texel holds the farthest depth of the four below it. Its size is a power
// of two; what lies outside of the picture counts as covered. Depth is reversed: 0 is far away.
@group(0) @binding(0) var depth: texture_depth_2d;
@group(0) @binding(1) var samples: texture_depth_multisampled_2d;
@group(0) @binding(2) var finer: texture_2d<f32>;
@group(0) @binding(3) var coarser: texture_storage_2d<r32float, write>;

@compute @workgroup_size(8, 8)
fn first(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(depth);
    var far = 1.0;
    for (var i = 0u; i < 4u; i++) {
        let at = id.xy * 2u + vec2<u32>(i & 1u, i >> 1u);
        if (all(at < size)) {
            far = min(far, textureLoad(depth, at, 0));
        }
    }
    textureStore(coarser, id.xy, vec4<f32>(far));
}

@compute @workgroup_size(8, 8)
fn first_samples(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(samples);
    let count = i32(textureNumSamples(samples));
    var far = 1.0;
    for (var i = 0u; i < 4u; i++) {
        let at = id.xy * 2u + vec2<u32>(i & 1u, i >> 1u);
        if (all(at < size)) {
            for (var s = 0; s < count; s++) {
                far = min(far, textureLoad(samples, at, s));
            }
        }
    }
    textureStore(coarser, id.xy, vec4<f32>(far));
}

@compute @workgroup_size(8, 8)
fn next(@builtin(global_invocation_id) id: vec3<u32>) {
    let last = textureDimensions(finer) - 1u;
    var far = 1.0;
    for (var i = 0u; i < 4u; i++) {
        far = min(far, textureLoad(finer, min(id.xy * 2u + vec2<u32>(i & 1u, i >> 1u), last), 0).x);
    }
    textureStore(coarser, id.xy, vec4<f32>(far));
}

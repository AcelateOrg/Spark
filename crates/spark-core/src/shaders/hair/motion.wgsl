
struct HairMotion {
    @builtin(position) clip: vec4<f32>,
    @location(0) previous: vec4<f32>,
};

@vertex
fn hair_motion_vs(@builtin(vertex_index) vertex: u32, @builtin(instance_index) strand: u32) -> HairMotion {
    let e = hair_edge(vertex, strand);
    let old = hair_before[e.point].xyz + e.aside;
    return HairMotion(hair.clip * vec4<f32>(e.world, 1.0), frame.prev_view_proj * vec4<f32>(old, 1.0));
}

@fragment
fn hair_motion_fs(p: HairMotion) -> @location(0) vec4<f32> {
    let uv = p.clip.xy / input_size();
    let depth = raw_depth(uv);
    // A strand is a pixel wide: the middle of the pixel and the sample of the depth may lie on both of its edges.
    let margin = 2.0 * fwidth(p.clip.z) + 0.00001 * depth;
    if (depth == 0.0 || abs(depth - p.clip.z) > margin) {
        discard;
    }
    return projected_motion(uv, p.previous, false);
}

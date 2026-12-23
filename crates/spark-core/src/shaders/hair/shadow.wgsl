
@vertex
fn hair_shadow_vs(@builtin(vertex_index) vertex: u32, @builtin(instance_index) strand: u32) -> @builtin(position) vec4<f32> {
    return hair.clip * vec4<f32>(hair_edge(vertex, strand).world, 1.0);
}


// Clusters in a shadow map; everything else as in shadow.wgsl.
fn virtual_placed(cluster: vec4<u32>, index: u32) -> vec3<f32> {
    spark_virtual_object(cluster.x, vec3<f32>(0.0), false);
    let position = bitcast<vec3<f32>>(spark_pages[spark_virtual_vertex(cluster, index)].xyz);
    return spark_sway((object.model * vec4<f32>(position, 1.0)).xyz);
}

@vertex
fn virtual_vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    return light_view_proj * vec4<f32>(virtual_placed(spark_virtual[index >> 7u], index), 1.0);
}

@vertex
fn virtual_mask_vs(@builtin(vertex_index) index: u32) -> ShadowVertex {
    let cluster = spark_virtual[index >> 7u];
    let world = virtual_placed(cluster, index);
    let second = spark_pages[spark_virtual_vertex(cluster, index) + 1u];
    return shadow_vertex(world, bitcast<vec2<f32>>(second.xy), spark_virtual_color(second).a);
}

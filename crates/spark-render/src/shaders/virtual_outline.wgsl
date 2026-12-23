
// The clusters of an outlined object in the mask.
@group(2) @binding(5) var<storage, read> spark_virtual_items: array<vec4<u32>>;

@vertex
fn virtual_mask_vs(@builtin(vertex_index) index: u32) -> Solid {
    let cluster = spark_virtual[index >> 7u];
    spark_virtual_object(cluster.x, vec3<f32>(0.0), false);
    let position = bitcast<vec3<f32>>(spark_pages[spark_virtual_vertex(cluster, index)].xyz);
    let at = spark_virtual_items[cluster.z * 3u + 2u].z;
    let line = spark_virtual_items[at + 5u];
    var s: Solid;
    s.clip = outline.view_proj * (object.model * vec4<f32>(position, 1.0));
    s.color = bitcast<vec4<f32>>(spark_virtual_items[at + 4u]);
    s.through = bitcast<f32>(line.x);
    return s;
}

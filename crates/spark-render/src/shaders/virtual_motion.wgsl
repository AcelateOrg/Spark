
// The motion of moving virtual objects: the clusters of the picture again, with the place they had one frame ago.
@group(2) @binding(5) var<storage, read> spark_virtual_items: array<vec4<u32>>;

@vertex
fn virtual_motion_vs(@builtin(vertex_index) index: u32) -> MotionPixel {
    let cluster = spark_virtual[index >> 7u];
    spark_virtual_object(cluster.x, frame.camera_pos.xyz, true);
    let position = bitcast<vec3<f32>>(spark_pages[spark_virtual_vertex(cluster, index)].xyz);
    let world = object.model * vec4<f32>(position, 1.0);
    // From where the object is now to where it was. All zero: it is new, and w = 0 rejects the history.
    let at = spark_virtual_items[cluster.z * 3u + 2u].z;
    let back = mat4x4<f32>(
        bitcast<vec4<f32>>(spark_virtual_items[at]), bitcast<vec4<f32>>(spark_virtual_items[at + 1u]),
        bitcast<vec4<f32>>(spark_virtual_items[at + 2u]), bitcast<vec4<f32>>(spark_virtual_items[at + 3u]),
    );
    return MotionPixel(frame.view_proj * world, frame.prev_view_proj * (back * world));
}

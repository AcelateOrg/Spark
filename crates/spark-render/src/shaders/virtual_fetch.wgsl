
// ─── Virtual geometry (crates/spark-render/src/virtual_geometry.rs) ───

// The clusters to draw: object as the draws address it, first record of the cluster, item, -. An index is the place in
// this list and seven bits of the vertex.
@group(1) @binding(3) var<storage, read> spark_virtual: array<vec4<u32>>;
// The clusters themselves; packed by crates/spark-types/src/virtual_mesh.rs.
@group(1) @binding(4) var<storage, read> spark_pages: array<vec4<u32>>;

// Loads the object of a cluster like `spark_load_object` does for an instance.
fn spark_virtual_object(word: u32, eye: vec3<f32>, by_distance: bool) -> u32 {
    if ((word & 0x80000000u) != 0u) {
        return spark_load_object(word, eye, by_distance);
    }
    object = spark_objects[word & SPARK_SLOT];
    return word;
}

// First record of a vertex.
fn spark_virtual_vertex(cluster: vec4<u32>, index: u32) -> u32 {
    return spark_pages[cluster.y + 2u].z + (index & 127u) * 2u;
}

// A direction from the octahedron it was laid out on.
fn spark_unfold(e: vec2<f32>) -> vec3<f32> {
    var v = vec3<f32>(e, 1.0 - abs(e.x) - abs(e.y));
    let t = max(-v.z, 0.0);
    v.x += select(t, -t, v.x >= 0.0);
    v.y += select(t, -t, v.y >= 0.0);
    return normalize(v);
}

fn spark_virtual_color(record: vec4<u32>) -> vec4<f32> {
    let c = unpack4x8unorm(record.w);
    return vec4<f32>(c.rgb * c.rgb, c.a);
}

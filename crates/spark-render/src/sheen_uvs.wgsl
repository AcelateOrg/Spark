// Bind-pose vertex order, including GPU and CPU skinning. This entry is part of the built-in shader, never a game shader.
// The other maps do not use these coordinates. VertexInput is unchanged.
@vertex
fn spark_sheen_vs(v: VertexInput, @location(5) coords: vec4<f32>, @builtin(vertex_index) vertex: u32, @builtin(instance_index) index: u32) -> Fragment {
    return spark_sheen_vertex(v, coords, index, vertex);
}

@vertex
fn spark_sheen_uv2_vs(
    v: VertexInput,
    @location(5) coords: vec4<f32>,
    @location(6) uv2: vec2<f32>,
    @builtin(vertex_index) vertex: u32, @builtin(instance_index) index: u32,
) -> Fragment {
    var f = spark_sheen_vertex(v, coords, index, vertex);
    f.uv2 = uv2 * object.info.xy + spark_texture_offset();
    return f;
}

@vertex
fn spark_sheen_light_vs(
    v: VertexInput,
    @location(5) coords: vec4<f32>,
    @location(6) uv2: vec4<f32>,
    @builtin(vertex_index) vertex: u32, @builtin(instance_index) index: u32,
) -> Fragment {
    var f = spark_sheen_vertex(v, coords, index, vertex);
    f.uv2 = uv2.xy * object.info.xy + spark_texture_offset();
    f.light_uv = uv2.zw;
    return f;
}

fn spark_sheen_vertex(v: VertexInput, coords: vec4<f32>, index: u32, vertex: u32) -> Fragment {
    let word = spark_load_object(index, frame.camera_pos.xyz, true);
    let bent = spark_bend(v.position, v.normal, v.tangent.xyz, vertex);
    var posed = v;
    posed.position = bent.position;
    posed.normal = bent.normal;
    posed.tangent = vec4<f32>(bent.tangent, v.tangent.w);
    var f = default_vertex(posed);
    f.vertex_color = vec4<f32>(v.color.rgb * spark_tint, v.color.a);
    f.uv2 = f.uv;
    f.spark_instance = word;
    let m = object.normal_matrix;
    let rough = vec4<f32>(m[0].w, m[1].w, m[2].w, object.terrain.y);
    let uv = coords * object.info.xyxy;
    f.custom = vec4<f32>(spark_sheen_uv(uv.xy, m[3], object.terrain.z), spark_sheen_uv(uv.zw, rough, object.terrain.w));
    return f;
}

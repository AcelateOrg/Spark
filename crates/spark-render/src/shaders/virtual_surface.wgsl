
fn spark_virtual_color_of(value: u32) -> vec3<f32> {
    let h = value * 2654435761u;
    return vec3<f32>(f32((h >> 24u) & 255u), f32((h >> 16u) & 255u), f32((h >> 8u) & 255u)) / 255.0 * 0.85 + 0.1;
}

fn spark_virtual_input(cluster: vec4<u32>, index: u32) -> VertexInput {
    let at = spark_virtual_vertex(cluster, index);
    let first = spark_pages[at];
    let second = spark_pages[at + 1u];
    var v: VertexInput;
    v.position = bitcast<vec3<f32>>(first.xyz);
    v.normal = spark_unfold(unpack2x16snorm(first.w));
    v.uv = bitcast<vec2<f32>>(second.xy);
    v.tangent = vec4<f32>(0.0);
    if (second.z != 0u) {
        let t = vec2<f32>(f32((second.z & 0xffffu) - 1u) / 65534.0, f32((second.z >> 16u) & 0x7fffu) / 32767.0) * 2.0 - 1.0;
        v.tangent = vec4<f32>(spark_unfold(t), select(1.0, -1.0, (second.z >> 31u) != 0u));
    }
    v.color = spark_virtual_color(second);
    return v;
}

fn spark_virtual_body(cluster: vec4<u32>, index: u32) -> Fragment {
    let word = spark_virtual_object(cluster.x, frame.camera_pos.xyz, true);
    var f = spark_vs_loaded(spark_virtual_input(cluster, index), word, index);
    let view = u32(frame.ibl.w + 0.5);
    if (view == 12u) {
        f.vertex_color = vec4<f32>(spark_virtual_color_of(cluster.y), f.vertex_color.a);
    } else if (view == 13u) {
        // Red is full detail; every level halves the triangles.
        let level = f32((spark_pages[cluster.y + 3u].x >> 16u) & 0xffu);
        let hue = min(level / 10.0, 1.0) * 4.0;
        let c = clamp(vec3<f32>(abs(hue - 3.0) - 1.0, 2.0 - abs(hue - 2.0), 2.0 - abs(hue - 4.0)), vec3<f32>(0.0), vec3<f32>(1.0));
        f.vertex_color = vec4<f32>(select(c, vec3<f32>(1.0, hue, 0.0), hue < 1.0), f.vertex_color.a);
    }
    return f;
}

@vertex
fn spark_virtual_vs(@builtin(vertex_index) index: u32) -> Fragment {
    return spark_virtual_body(spark_virtual[index >> 7u], index);
}

// Meshes with a second UV set or coordinates of their own for fabric maps, where something reads them.
override SPARK_VIRTUAL_UV2: bool = false;
override SPARK_VIRTUAL_FABRIC: bool = false;

@vertex
fn spark_virtual_extra_vs(@builtin(vertex_index) index: u32) -> Fragment {
    let cluster = spark_virtual[index >> 7u];
    var f = spark_virtual_body(cluster, index);
    let first = spark_pages[cluster.y + 3u].z;
    if (first == 0u) {
        return f;
    }
    let at = first + (index & 127u) * 2u;
    if (SPARK_VIRTUAL_UV2) {
        f.uv2 = bitcast<vec2<f32>>(spark_pages[at].xy) * object.info.xy + spark_texture_offset();
    }
    if (SPARK_VIRTUAL_FABRIC) {
        let m = object.normal_matrix;
        let rough = vec4<f32>(m[0].w, m[1].w, m[2].w, object.terrain.y);
        let uv = bitcast<vec4<f32>>(spark_pages[at + 1u]) * object.info.xyxy;
        f.custom = vec4<f32>(spark_sheen_uv(uv.xy, m[3], object.terrain.z), spark_sheen_uv(uv.zw, rough, object.terrain.w));
    }
    return f;
}

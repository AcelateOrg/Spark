
// ─── What the rays found, read by the surface of a pixel (crates/spark-render/src/raytrace) ───

struct SparkTraceInfo {
    size: vec4<f32>,          // size of the traced image, scene pixels for each of its pixels, reach of the rays (m)
    strength: vec4<f32>,      // reflections, light known (0 / 1), sun known (0 / 1), strength of the bounced light
    extra: vec4<f32>,         // some caster is only in the shadow maps (0 / 1)
    lamps: array<vec4<u32>, 2>, // light index + 1 of each traced lamp
};
@group(0) @binding(27) var<uniform> spark_trace_info: SparkTraceInfo;
// Layers: view depth, normal and roughness; reflection; bounced light; sun and three lamps; four more lamps.
@group(0) @binding(28) var spark_trace_image: texture_2d_array<f32>;

fn spark_unfold_normal(e: vec2<f32>) -> vec3<f32> {
    var n = vec3<f32>(e, 1.0 - abs(e.x) - abs(e.y));
    let t = max(-n.z, 0.0);
    n.x = n.x - select(-t, t, n.x >= 0.0);
    n.y = n.y - select(-t, t, n.y >= 0.0);
    return normalize(n);
}

fn spark_load_traced(f: Fragment) {
    let depth = -(frame.view * vec4<f32>(f.world_pos, 1.0)).z;
    let slope = vec2<f32>(dpdx(depth), dpdy(depth));
    let far = spark_trace_info.size.w;
    if (depth >= far) {
        return;
    }
    let scale = spark_trace_info.size.z;
    let pixel = floor(f.clip.xy);
    let at = pixel / scale;
    let corner = floor(at);
    let part = at - corner;
    let last = vec2<i32>(spark_trace_info.size.xy) - 1;
    let n = normalize(f.normal);
    let tolerance = 0.01 * depth + 0.02 + length(slope) * scale;
    var sum = array<vec4<f32>, 4>();
    var rough = 0.0;
    var total = 0.0;
    for (var k = 0u; k < 4u; k = k + 1u) {
        let step = vec2<f32>(f32(k & 1u), f32(k >> 1u));
        let share = mix(1.0 - part, part, step);
        // The nearest one always counts a little: a thin thing may cover only that.
        var weight = share.x * share.y + select(0.0, 0.01, k == 0u);
        if (weight <= 0.0) {
            continue;
        }
        let cell = min(vec2<i32>(corner + step), last);
        let guide = textureLoad(spark_trace_image, cell, 0, 0);
        let expected = depth + dot(slope, (corner + step) * scale - pixel);
        let off = abs(guide.x - expected) / tolerance;
        if (guide.x <= 0.0 || off >= 1.0) {
            continue;
        }
        weight = weight * (1.0 - off * off) * smoothstep(-0.1, 0.8, dot(n, spark_unfold_normal(guide.yz)));
        if (weight <= 0.0) {
            continue;
        }
        for (var l = 0; l < 4; l = l + 1) {
            sum[l] = sum[l] + textureLoad(spark_trace_image, cell, l + 1, 0) * weight;
        }
        rough = rough + guide.w * weight;
        total = total + weight;
    }
    if (total < 1e-4) {
        return; // a sliver no ray started from: shaded the usual way
    }
    let near = 1.0 - smoothstep(far * 0.8, far, depth);
    let strength = spark_trace_info.strength;
    let reflection = sum[0] / total;
    let light = sum[1] / total;
    spark_traced.reflection = vec4<f32>(reflection.rgb / max(reflection.a, 1e-4), reflection.a * near * strength.x);
    spark_traced.light = vec4<f32>(light.rgb / max(light.a, 1e-4), light.a * near);
    spark_traced.known = vec3<f32>(select(0.0, 1.0, strength.x > 0.0), strength.y, strength.w * near);
    spark_traced.roughness = rough / total;
    spark_traced.sun = vec3<f32>(strength.z, clamp(sum[2].x / total, 0.0, 1.0), spark_trace_info.extra.x);
    let lamps = spark_trace_info.lamps;
    let first = sum[2] / total;
    let second = sum[3] / total;
    spark_traced_lamps[0] = vec2<f32>(f32(lamps[0].x), clamp(first.y, 0.0, 1.0));
    spark_traced_lamps[1] = vec2<f32>(f32(lamps[0].y), clamp(first.z, 0.0, 1.0));
    spark_traced_lamps[2] = vec2<f32>(f32(lamps[0].z), clamp(first.w, 0.0, 1.0));
    spark_traced_lamps[3] = vec2<f32>(f32(lamps[0].w), clamp(second.x, 0.0, 1.0));
    spark_traced_lamps[4] = vec2<f32>(f32(lamps[1].x), clamp(second.y, 0.0, 1.0));
    spark_traced_lamps[5] = vec2<f32>(f32(lamps[1].y), clamp(second.z, 0.0, 1.0));
    spark_traced_lamps[6] = vec2<f32>(f32(lamps[1].z), clamp(second.w, 0.0, 1.0));
}

@fragment
fn spark_traced_fs(f: Fragment, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    spark_begin(f);
    let g = spark_facing(f, front);
    spark_load_traced(g);
    return spark_shade(g);
}

// For shaders that move their vertices, see `spark_plane_depth`.
@fragment
fn spark_traced_fs_stable(f: Fragment, @builtin(front_facing) front: bool) -> SparkStableOut {
    spark_begin(f);
    let g = spark_facing(f, front);
    spark_load_traced(g);
    var o: SparkStableOut;
    o.depth = spark_plane_depth(f);
    o.color = spark_shade(g);
    return o;
}

// Normal and roughness of what the rays start from. A shader that never asks for light keeps the values of its mesh.
@fragment
fn spark_trace_surface_fs(f: Fragment, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    spark_begin(f);
    let g = spark_facing(f, front);
    spark_wants_surface = true;
    spark_tell_surface(g.normal, object.pbr.y);
    let color = spark_shade(g);
    // The color itself is of no use, but cutouts must stay cut out.
    if (color.a < 0.0) {
        discard;
    }
    return spark_told_surface;
}

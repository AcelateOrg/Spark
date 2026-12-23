
// ─── See-through surfaces kept as layers of a pixel (crates/spark-render/src/layers.rs) ───

// [0] places taken, [1] width of the picture, [4..] the last layer of every pixel, then the layers:
// depth, red and green (premultiplied half floats), blue with 8 bits of opacity and 8 of covered samples, the layer
// drawn before.
@group(0) @binding(23) var<storage, read_write> spark_layers: array<atomic<u32>>;

override SPARK_SAMPLES: f32 = 1.0;
override SPARK_ADDS_LIGHT: bool = false;

@fragment
fn spark_layered_fs(f: Fragment, @builtin(front_facing) front: bool, @builtin(sample_mask) covered: u32) -> @location(0) vec4<f32> {
    spark_begin(f);
    let pixel = vec2<u32>(f.clip.xy);
    let color = spark_shade(spark_facing(f, front));
    // Storing a layer happens before the depth test of the pipeline, so the scene in front is asked here.
    if (f.clip.z < textureLoad(spark_opaque_depth, vec2<i32>(pixel), 0)) {
        discard;
    }
    let size = vec2<u32>(frame.screen.xy);
    if (pixel.x >= size.x || pixel.y >= size.y || color.a <= 0.0) {
        discard;
    }
    let first = 4u + size.x * size.y;
    let index = atomicAdd(&spark_layers[0], 1u);
    if (index >= (arrayLength(&spark_layers) - first) / 4u) {
        // No room is left: blended the usual way, under the stored layers.
        return color;
    }
    let opacity = clamp(color.a, 0.0, 1.0);
    let light = min(color.rgb * opacity, vec3<f32>(65000.0));
    // Always eight samples: fewer are repeated.
    var samples = covered & 255u;
    if (SPARK_SAMPLES < 1.5) {
        samples = 255u;
    } else if (SPARK_SAMPLES < 2.5) {
        samples = (samples & 3u) * 85u;
    } else if (SPARK_SAMPLES < 4.5) {
        samples = (samples & 15u) * 17u;
    }
    let hides = select(u32(opacity * 255.0 + 0.5), 0u, SPARK_ADDS_LIGHT);
    let at = first + index * 4u;
    atomicStore(&spark_layers[at], bitcast<u32>(f.clip.z));
    atomicStore(&spark_layers[at + 1u], pack2x16float(light.rg));
    atomicStore(&spark_layers[at + 2u], (pack2x16float(vec2<f32>(light.b, 0.0)) & 65535u) | (hides << 16u) | (samples << 24u));
    atomicStore(&spark_layers[1], size.x);
    let before = atomicExchange(&spark_layers[4u + pixel.y * size.x + pixel.x], at);
    atomicStore(&spark_layers[at + 3u], before);
    return vec4<f32>(0.0);
}

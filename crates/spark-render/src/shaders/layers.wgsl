// Puts the see-through layers of every pixel together, nearest over farthest (see `layers.rs`).
@group(0) @binding(23) var<storage, read> layers: array<u32>;

// The nearest layers are sorted exactly. What lies behind them is mixed in the order it was drawn in.
const EXACT: u32 = 24u;
const MOST: u32 = 512u;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn layer_color(at: u32) -> vec4<f32> {
    let tail = layers[at + 2u];
    return vec4<f32>(unpack2x16float(layers[at + 1u]), unpack2x16float(tail).x, f32((tail >> 16u) & 255u) / 255.0);
}

fn compose(places: array<u32, EXACT>, count: u32, samples: u32, rest: vec4<f32>) -> vec4<f32> {
    var order = places;
    var sum = vec4<f32>(0.0);
    for (var i = 0u; i < count; i++) {
        let at = order[i];
        if (((layers[at + 2u] >> 24u) & samples) != 0u) {
            sum += layer_color(at) * (1.0 - sum.a);
        }
    }
    return sum + rest * (1.0 - sum.a);
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let width = layers[1];
    var at = layers[4u + u32(position.y) * width + u32(position.x)];
    if (at == 0u) {
        discard;
    }
    // Places in the list, from near to far.
    var places: array<u32, EXACT>;
    var depths: array<f32, EXACT>;
    var count = 0u;
    var rest = vec4<f32>(0.0);
    // The samples every layer covers.
    var whole = 255u;
    for (var step = 0u; step < MOST && at != 0u; step++) {
        var place = at;
        var depth = bitcast<f32>(layers[at]);
        whole &= layers[at + 2u] >> 24u;
        at = layers[at + 3u];
        // The list starts with what was drawn last. Of two equal depths that one is in front.
        var i = 0u;
        while (i < count && depths[i] >= depth) {
            i++;
        }
        while (i < count) {
            let other = places[i];
            let other_depth = depths[i];
            places[i] = place;
            depths[i] = depth;
            place = other;
            depth = other_depth;
            i++;
        }
        if (count < EXACT) {
            places[count] = place;
            depths[count] = depth;
            count++;
        } else {
            let share = f32(countOneBits(layers[place + 2u] >> 24u)) / 8.0;
            rest += layer_color(place) * share * (1.0 - rest.a);
        }
    }
    if (whole == 255u) {
        return compose(places, count, 255u, rest);
    }
    // Two triangles meet in this pixel, or a surface ends in it: every sample has layers of its own.
    var sum = vec4<f32>(0.0);
    for (var i = 0u; i < 8u; i++) {
        sum += compose(places, count, 1u << i, rest);
    }
    return sum / 8.0;
}

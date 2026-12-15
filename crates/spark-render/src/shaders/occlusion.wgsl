// Reduces one frame's scene depth into a Hi-Z tile grid (see `occlusion.rs`).
//
// A fullscreen triangle covers the whole grid target, so a fragment's `@builtin(position)` is its own tile (tx, ty):
// the fragment reads the TILE x TILE depth texels under that tile and writes their smallest and their largest depth.
// Reversed-Z depth is left exactly as it is (near = 1, far = 0): the CPU turns a depth into an eye distance along the
// camera axis with the frame's own inverse view-projection, so this pass knows nothing about the projection.
@group(0) @binding(0) var scene_depth: texture_depth_2d;

// Tile edge in scene pixels; must match `TILE` in `occlusion.rs`.
const TILE: i32 = 16;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec2<f32> {
    let origin = vec2<i32>(position.xy) * TILE;
    let size = vec2<i32>(textureDimensions(scene_depth, 0));
    // The identity elements for min / max. Neither is a valid depth (a depth is 0..1), so a tile that read no texel
    // decodes on the CPU to "no surface": it can hide nothing instead of hiding everything.
    var smallest = 1e30;
    var largest = -1.0;
    for (var y = 0; y < TILE; y = y + 1) {
        let py = origin.y + y;
        if (py >= size.y) {
            break;
        }
        for (var x = 0; x < TILE; x = x + 1) {
            let px = origin.x + x;
            if (px >= size.x) {
                break;
            }
            let depth = textureLoad(scene_depth, vec2<i32>(px, py), 0);
            smallest = min(smallest, depth);
            largest = max(largest, depth);
        }
    }
    return vec2<f32>(smallest, largest);
}

// Meshlet LOD for engine terrain grids. One workgroup appends a visible tile to its chunk's
// index stream. Only that chunk's existing DrawIndexedIndirect block changes, never the number
// of draw calls. The CPU reserved the full fine mesh, including its original outer skirts.
struct Params {
    view_proj: mat4x4<f32>,
    camera: vec4<f32>,
    info: vec4<u32>, // Object stride in vec4s, first meshlet statistics counter.
};

struct Tile {
    lo: vec4<f32>,   // bounds including skirts; w = squared LOD switch distance
    hi: vec4<f32>,   // w = surface centre y, independent of skirt depth
    draw: vec4<u32>, // indirect block, object slot, top-left grid vertex, vertex row stride
    grid: vec4<u32>, // tile x, z, number of tiles horizontally, vertically
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> tiles: array<Tile>;
@group(0) @binding(2) var<storage, read> patterns: array<u32>;
@group(0) @binding(3) var<storage, read> objects: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> args: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read_write> indices: array<u32>;
@group(0) @binding(6) var<storage, read_write> counts: array<atomic<u32>>;

const SIDE: u32 = 8u;
const LOCAL_ROW: u32 = 9u;
const PATTERN_WORDS: u32 = 385u;
const LEFT: u32 = 1u;
const RIGHT: u32 = 2u;
const TOP: u32 = 4u;
const BOTTOM: u32 = 8u;

fn coarse(tile: Tile, model: mat4x4<f32>) -> bool {
    let c = (tile.lo.xyz + tile.hi.xyz) * 0.5;
    let centre = (model * vec4<f32>(c.x, tile.hi.w, c.z, 1.0)).xyz;
    let delta = params.camera.xyz - centre;
    return dot(delta, delta) >= tile.lo.w;
}

// Clip-plane test in homogeneous coordinates. Add each transformed half axis' absolute projection,
// not a radius scaled by just one world axis. This is conservative under shear and reflection.
fn outside(tile: Tile, model: mat4x4<f32>) -> bool {
    let mvp = params.view_proj * model;
    let centre = mvp * vec4<f32>((tile.lo.xyz + tile.hi.xyz) * 0.5, 1.0);
    let extent = (tile.hi.xyz - tile.lo.xyz) * 0.5;
    let ex = mvp[0] * extent.x;
    let ey = mvp[1] * extent.y;
    let ez = mvp[2] * extent.z;
    let radius = abs(ex) + abs(ey) + abs(ez);
    let high = centre + radius;
    let low = centre - radius;
    return high.x < -high.w || low.x > high.w || high.y < -high.w || low.y > high.w || high.z < 0.0 || low.z > high.w;
}

fn boundary(tile: Tile) -> u32 {
    return select(0u, LEFT, tile.grid.x == 0u)
         | select(0u, RIGHT, tile.grid.x + 1u == tile.grid.z)
         | select(0u, TOP, tile.grid.y == 0u)
         | select(0u, BOTTOM, tile.grid.y + 1u == tile.grid.w);
}

fn choose(id: u32, tile: Tile, model: mat4x4<f32>, border: u32) -> u32 {
    if !coarse(tile, model) {
        return 0u;
    }
    // Preserve the full boundary at skirts and where an adjacent tile chose the fine level.
    // Neighbours are in this same chunk, in row-major order. Never read over a chunk boundary.
    var mask = border;
    if ((border & LEFT) == 0u && !coarse(tiles[id - 1u], model)) { mask |= LEFT; }
    if ((border & RIGHT) == 0u && !coarse(tiles[id + 1u], model)) { mask |= RIGHT; }
    if ((border & TOP) == 0u && !coarse(tiles[id - tile.grid.z], model)) { mask |= TOP; }
    if ((border & BOTTOM) == 0u && !coarse(tiles[id + tile.grid.z], model)) { mask |= BOTTOM; }
    return 1u + mask;
}

// spark_core::terrain::add_skirts appends paired top/bottom vertices, then left/right,
// reusing all four corners. The first pair on each horizontal edge creates both endpoints.
fn lower(vertex: u32, row: u32, height: u32) -> u32 {
    let x = vertex % row;
    let z = vertex / row;
    let base = row * (height + 1u);
    if z == 0u { return base + select(2u * x, x, x < 2u); }
    if z == height { return base + select(2u * x + 1u, x + 2u, x < 2u); }
    return base + 2u * (row + z - 1u) + select(0u, 1u, x != 0u);
}

fn skirt(start: u32, a: u32, b: u32, row: u32, height: u32) {
    let sa = lower(a, row, height);
    let sb = lower(b, row, height);
    indices[start] = a;
    indices[start + 1u] = b;
    indices[start + 2u] = sa;
    indices[start + 3u] = b;
    indices[start + 4u] = sb;
    indices[start + 5u] = sa;
}

var<workgroup> pattern_start: u32;
var<workgroup> index_start: u32;
var<workgroup> face_words: u32;

@compute @workgroup_size(64)
fn main(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let tile = tiles[group.x];
    let border = boundary(tile);
    if lane == 0u {
        face_words = 0u;
        let arg = tile.draw.x * 5u;
        let base = tile.draw.y * params.info.x;
        let model = mat4x4<f32>(objects[base], objects[base + 1u], objects[base + 2u], objects[base + 3u]);
        if atomicLoad(&args[arg + 1u]) > 0u && !outside(tile, model) {
            let mode = choose(group.x, tile, model, border);
            pattern_start = mode * PATTERN_WORDS;
            face_words = patterns[pattern_start];
            let total = face_words + countOneBits(border) * SIDE * 6u;
            index_start = atomicLoad(&args[arg + 2u]) + atomicAdd(&args[arg], total);
            atomicAdd(&counts[params.info.y], 1u);
            if mode != 0u { atomicAdd(&counts[params.info.y + 1u], 1u); }
            atomicAdd(&counts[params.info.y + 2u], total / 3u);
        }
    }
    workgroupBarrier();
    if face_words == 0u { return; }
    let row = tile.draw.w;
    for (var i = lane; i < face_words; i += 64u) {
        let local = patterns[pattern_start + 1u + i];
        indices[index_start + i] = tile.draw.z + (local / LOCAL_ROW) * row + local % LOCAL_ROW;
    }
    if lane >= SIDE { return; }
    let height = tile.grid.w * SIDE;
    var at = index_start + face_words + lane * 6u;
    let a = tile.draw.z + lane * row;
    let b = tile.draw.z + lane;
    if (border & LEFT) != 0u {
        skirt(at, a, a + row, row, height);
        at += SIDE * 6u;
    }
    if (border & RIGHT) != 0u {
        skirt(at, a + SIDE, a + SIDE + row, row, height);
        at += SIDE * 6u;
    }
    if (border & TOP) != 0u {
        skirt(at, b, b + 1u, row, height);
        at += SIDE * 6u;
    }
    if (border & BOTTOM) != 0u {
        skirt(at, b + SIDE * row, b + SIDE * row + 1u, row, height);
    }
}

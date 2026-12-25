// GPU culling: one invocation per color-pass instance record. It rejects a record the camera frustum cannot see and,
// for an opaque one, a record the previous frame's Hi-Z pyramid proves hidden, then appends the survivors to their
// batch's compacted list and bumps that batch's indirect instance count.
//
// The CPU maintains the records and shadow addresses; this pass only decides what the color pass draws. Every decision
// mirrors `culling.rs` (phase 1) and `occlusion.rs::hidden` (phase 2) so the GPU and CPU paths draw the same objects.
// The pyramid is the CPU-decoded level 0 (eye distances along the camera axis), uploaded as a plain array: the GPU
// never decodes depth and can never disagree with the CPU about a tile's distance.

struct CullParams {
    view_proj: mat4x4<f32>,
    camera: vec4<f32>,      // xyz camera position, w near plane
    forward: vec4<f32>,     // xyz camera forward axis, w far plane
    grid: vec4<f32>,        // x scale, y scale (scene size / tile edge), z tiles x, w tiles y
    flags: vec4<f32>,       // occlusion on (0 / 1), nearest surface, margin base, margin fraction
    prev_view_proj: mat4x4<f32>,
    counters: vec4<u32>,    // color record count, batch count, 0, 0
};

// One instance record the pass may draw. `min` / `max` are the object's local bounds; the model matrix comes from the
// object buffer at `info.z`. `info`: x = batch index, y = flags (1 = opaque), z = object slot (the top byte
// is the cross-fade of its level of detail and passes through),
// w = opaque list base or depth-ordered blended destination (0xffffffff when clipped).
struct CullRecord {
    min: vec4<f32>,
    max: vec4<f32>,
    info: vec4<u32>,
};

// Matches `ObjectUniform` (and `struct Object` in spark-core's object.wgsl): 384 bytes, so `objects[i]` lands on
// record i.
struct Object {
    model: mat4x4<f32>,
    normal_matrix: mat4x4<f32>,
    color: vec4<f32>,
    data: vec4<f32>,
    info: vec4<f32>,
    pbr: vec4<f32>,
    emissive: vec4<f32>,
    coat: vec4<f32>,
    glass: vec4<f32>,
    glass_tint: vec4<f32>,
    subsurface: vec4<f32>,
    subsurface_tint: vec4<f32>,
    terrain: vec4<f32>,
    relief: vec4<f32>,
    detail: vec4<f32>,
    extra: vec4<f32>,
    film: vec4<f32>,
    light: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: CullParams;
@group(0) @binding(1) var<storage, read> records: array<CullRecord>;
// One survivor counter per batch, then this frame's two result counters at `counters.y` (visible) and `counters.y + 1`
// (culled). The CPU seeds them to 0 before the dispatch and reads the last two at the start of the next frame.
@group(0) @binding(2) var<storage, read_write> counts: array<atomic<u32>>;
@group(0) @binding(3) var<storage, read_write> visible: array<u32>;
@group(0) @binding(4) var<storage, read_write> args: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read> objects: array<Object>;
@group(0) @binding(6) var<storage, read> grid: array<f32>;

// Five u32 words per indirect draw: index count, instance count, first index, base vertex, first instance.
const ARGS_WORDS: u32 = 5u;
// `occlusion.rs::QUERY_SPAN`'s level-0 equivalent: a box that spans more level-0 tiles than this is conservatively
// drawn, because walking a whole screen per object would cost more than the draw it saves. The CPU may reject such a
// box; a rejection it can prove is only ever a hidden object, so the picture is the same and the error is never visible.
const MAX_TILES_PER_BOX: u32 = 256u;

// Corner k of the local AABB: bit 0 = x max, bit 1 = y max, bit 2 = z max (the order in `Aabb::corners`).
fn corner(r: CullRecord, k: u32) -> vec3<f32> {
    let x = select(r.min.x, r.max.x, (k & 1u) != 0u);
    let y = select(r.min.y, r.max.y, (k & 2u) != 0u);
    let z = select(r.min.z, r.max.z, (k & 4u) != 0u);
    return vec3<f32>(x, y, z);
}

// `culling.rs::outside_frustum`: true only when every corner is outside one clip plane.
fn outside_frustum(vp: mat4x4<f32>, model: mat4x4<f32>, r: CullRecord) -> bool {
    // An empty box has no corner to test (`Aabb::is_empty`): the CPU never rejects one either.
    if (r.min.x > r.max.x) {
        return false;
    }
    let mvp = vp * model;
    var flags: u32 = 0x3fu;
    for (var k = 0u; k < 8u; k = k + 1u) {
        let c = mvp * vec4<f32>(corner(r, k), 1.0);
        var bit = 0u;
        if (c.x < -c.w) { bit = bit | 1u; }
        if (c.x > c.w) { bit = bit | 2u; }
        if (c.y < -c.w) { bit = bit | 4u; }
        if (c.y > c.w) { bit = bit | 8u; }
        if (c.z < 0.0) { bit = bit | 16u; }
        if (c.z > c.w) { bit = bit | 32u; }
        flags = flags & bit;
    }
    return flags != 0u;
}

// `occlusion.rs::hidden`: true only when every level-0 tile under the box's screen rectangle holds a real surface
// nearer than the box, with the same margin.
fn hidden(p: CullParams, model: mat4x4<f32>, r: CullRecord) -> bool {
    if (p.flags.x < 0.5) {
        return false;
    }
    // An empty box (`Aabb::is_empty`) hides nothing.
    if (r.min.x > r.max.x) {
        return false;
    }
    let center = (model * vec4<f32>((r.min.xyz + r.max.xyz) * 0.5, 1.0)).xyz;
    let scale = max(length(model[0].xyz), max(length(model[1].xyz), length(model[2].xyz)));
    let radius = length(r.max.xyz - r.min.xyz) * 0.5 * scale;
    if (!(radius > 0.0)) {
        return false;
    }
    let near_distance = max(dot(center - p.camera.xyz, p.forward.xyz) - radius, p.camera.w);
    if (!(near_distance == near_distance)) {
        return false;
    }
    // The nearest-surface prune of `hidden`: no surface on screen is nearer than the box, so no tile can prove it
    // hidden. It is an exact prune, so skipping it would change no decision.
    if (!(p.flags.y + p.flags.z + p.flags.w * p.flags.y < near_distance)) {
        return false;
    }
    let mvp = p.prev_view_proj * model;
    var x0 = 1e30;
    var x1 = -1e30;
    var y0 = 1e30;
    var y1 = -1e30;
    for (var k = 0u; k < 8u; k = k + 1u) {
        let clip = mvp * vec4<f32>(corner(r, k), 1.0);
        if (!(clip.w > 1e-6)) {
            return false;
        }
        let ndc = clip.xyz / clip.w;
        if (!(ndc.x == ndc.x) || !(ndc.y == ndc.y)) {
            return false;
        }
        let tx = (ndc.x * 0.5 + 0.5) * p.grid.x;
        let ty = (0.5 - ndc.y * 0.5) * p.grid.y;
        x0 = min(x0, tx);
        x1 = max(x1, tx);
        y0 = min(y0, ty);
        y1 = max(y1, ty);
    }
    let tw = i32(p.grid.z);
    let th = i32(p.grid.w);
    if (x1 < 0.0 || y1 < 0.0 || x0 >= f32(tw) || y0 >= f32(th)) {
        return false;
    }
    let a = u32(max(x0, 0.0));
    let b = u32(min(x1, f32(tw - 1)));
    let c = u32(max(y0, 0.0));
    let d = u32(min(y1, f32(th - 1)));
    if (a > b || c > d) {
        return false;
    }
    if ((b - a + 1u) * (d - c + 1u) > MAX_TILES_PER_BOX) {
        return false;
    }
    let far_plane = p.forward.w;
    for (var ty = c; ty <= d; ty = ty + 1u) {
        for (var tx = a; tx <= b; tx = tx + 1u) {
            let far = grid[ty * u32(tw) + tx];
            // Background and a tile that decoded to nothing are not surfaces.
            if (!(far < far_plane)) {
                return false;
            }
            let margin = p.flags.z + p.flags.w * far;
            if (!(far + margin < near_distance)) {
                return false;
            }
        }
    }
    return true;
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) groups: vec3<u32>) {
    // Tall scenes can exceed a device's one-dimensional dispatch limit.
    let index = gid.x + gid.y * groups.x * 64u;
    if (index >= params.counters.x) {
        return;
    }
    let r = records[index];
    let batch = r.info.x;
    if (r.info.y & 1u) == 0u {
        // Transparent objects are never Hi-Z culled. Use the already computed CPU
        // frustum mask and compacted rank. Count atomically, never order atomically.
        if r.info.w == 0xffffffffu {
            atomicAdd(&counts[params.counters.y + 1u], 1u);
            return;
        }
        visible[r.info.w] = r.info.z;
        atomicAdd(&args[batch * ARGS_WORDS + 1u], 1u);
        atomicAdd(&counts[params.counters.y], 1u);
        return;
    }
    let model = objects[r.info.z & 0xffffffu].model;
    if outside_frustum(params.view_proj, model, r) || hidden(params, model, r) {
        atomicAdd(&counts[params.counters.y + 1u], 1u);
        return;
    }
    let slot = atomicAdd(&counts[batch], 1u);
    visible[r.info.w + slot] = r.info.z;
    atomicMax(&args[batch * ARGS_WORDS + 1u], slot + 1u);
    atomicAdd(&counts[params.counters.y], 1u);
}

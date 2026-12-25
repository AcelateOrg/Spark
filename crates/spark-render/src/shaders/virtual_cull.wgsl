// Virtual geometry: what every view draws this frame (crates/spark-render/src/virtual_geometry.rs).
//
// Copies are placed first, then the tree of each one is walked down to the groups whose coarser version is too rough,
// and the clusters of those groups are tested one by one. The camera does it twice: against the depth of the last frame,
// then, once that is drawn, everything it had hidden against the new depth. The object record comes from object.wgsl in
// spark-core, which is put in front of this file.

struct Params {
    now: mat4x4<f32>,
    // The matrix of the depth pyramid the last frame left.
    before: mat4x4<f32>,
    eye: vec4<f32>,
    // Texels of level 0 the picture covers, levels, 1 when the pyramid of the last frame can be used.
    pyramid: vec4<f32>,
    // Copies, items, batches, indices per triangle.
    counts: vec4<u32>,
    // Room for nodes, clusters, visible clusters, triangles.
    room: vec4<u32>,
    // Second time around, the queue of nodes that is read.
    step: vec4<u32>,
};

struct View {
    planes: array<vec4<f32>, 6>,
    // w = near plane.
    eye: vec4<f32>,
    // Pixels per metre at one metre over the allowed error, 1 = orthographic.
    scale: vec4<f32>,
};

struct Item {
    // Object as the draws address it, copies, copies before, view.
    first: vec4<u32>,
    // Nodes and groups of the mesh, its root, batch.
    mesh: vec4<u32>,
    // Flags, how far the wind moves a vertex (f32), what the motion pass needs, -.
    more: vec4<u32>,
};

struct Copy {
    rows: array<vec4<f32>, 3>,
    // Item, largest scale (f32), object, -.
    info: vec4<u32>,
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> items: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read> views: array<View>;
// Nodes (three records) and groups (two) of every mesh.
@group(0) @binding(3) var<storage, read> tables: array<vec4<u32>>;
@group(0) @binding(4) var<storage, read> pages: array<vec4<u32>>;
@group(0) @binding(5) var<storage, read_write> copies: array<Copy>;
@group(0) @binding(6) var<storage, read_write> state: array<atomic<u32>>;
// Two queues of nodes, the hidden nodes, the clusters of both times.
@group(0) @binding(7) var<storage, read_write> work: array<vec2<u32>>;
// Object, first record of the cluster, item, triangles of the batch before.
@group(0) @binding(8) var<storage, read_write> visible: array<vec4<u32>>;
@group(0) @binding(9) var<storage, read_write> indices: array<u32>;
@group(0) @binding(10) var<storage, read_write> wanted: array<atomic<u32>>;
@group(0) @binding(11) var pyramid: texture_2d<f32>;
@group(0) @binding(12) var<storage, read_write> args: array<u32>;

const NONE: u32 = 0xffffffffu;
// Item flags.
const CAMERA: u32 = 1u;
const CONES: u32 = 2u;
const LOOSE: u32 = 4u;

// Places in `state`. The queues come first.
const HIDDEN_NODES: u32 = 2u;
const CLUSTERS: u32 = 3u;
const VISIBLE: u32 = 5u;
const VISIBLE_FIRST: u32 = 6u;
const TRIANGLES: u32 = 7u;
const COUNTERS: u32 = 8u;
const BATCHES: u32 = 16u;

fn item_at(i: u32) -> Item {
    return Item(items[i * 3u], items[i * 3u + 1u], items[i * 3u + 2u]);
}

fn placed(c: Copy, v: vec3<f32>) -> vec3<f32> {
    let at = vec4<f32>(v, 1.0);
    return vec3<f32>(dot(c.rows[0], at), dot(c.rows[1], at), dot(c.rows[2], at));
}

// An error on screen as a multiple of the allowed one. It only grows when the sphere or the error does, and every
// decision about a group is made with the very same numbers.
fn rough(view: u32, c: Copy, sphere: vec4<f32>, error: f32) -> f32 {
    let scale = bitcast<f32>(c.info.y);
    let eye = views[view].eye;
    let distance = max(distance(placed(c, sphere.xyz), eye.xyz) - sphere.w * scale, eye.w);
    return min(error * scale * views[view].scale.x / select(distance, 1.0, views[view].scale.y > 0.5), 1e20);
}

fn outside(view: u32, center: vec3<f32>, radius: f32) -> bool {
    for (var i = 0u; i < 6u; i++) {
        let plane = views[view].planes[i];
        if (dot(plane.xyz, center) + plane.w < -radius) {
            return true;
        }
    }
    return false;
}

// Whether the depth pyramid has something nearer everywhere in front of a sphere. Every doubt means no.
fn hidden(center: vec3<f32>, radius: f32) -> bool {
    var m = p.before;
    if (p.step.x == 1u) {
        m = p.now;
    } else if (p.pyramid.w < 0.5) {
        return false;
    }
    let base = m * vec4<f32>(center, 1.0);
    let x = m[0] * radius;
    let y = m[1] * radius;
    let z = m[2] * radius;
    var low = vec2<f32>(1e9);
    var high = vec2<f32>(-1e9);
    var near = 0.0;
    for (var i = 0u; i < 8u; i++) {
        let c = base + select(-x, x, (i & 1u) != 0u) + select(-y, y, (i & 2u) != 0u) + select(-z, z, (i & 4u) != 0u);
        if (c.w <= 1e-4) {
            return false;
        }
        let at = c.xyz / c.w;
        low = min(low, at.xy);
        high = max(high, at.xy);
        near = max(near, at.z);
    }
    if (near >= 1.0 || any(low >= vec2<f32>(1.0)) || any(high <= vec2<f32>(-1.0))) {
        return false;
    }
    let a = clamp(vec2<f32>(low.x, -high.y) * 0.5 + 0.5, vec2<f32>(0.0), vec2<f32>(1.0)) * p.pyramid.xy;
    let b = clamp(vec2<f32>(high.x, -low.y) * 0.5 + 0.5, vec2<f32>(0.0), vec2<f32>(1.0)) * p.pyramid.xy;
    let last = vec2<u32>(textureDimensions(pyramid)) - 1u;
    let first = min(vec2<u32>(a), last);
    let end = min(vec2<u32>(b), last);
    var level = 0u;
    // At most three by three texels.
    for (; f32(level) + 1.0 < p.pyramid.z && any((end >> vec2<u32>(level)) - (first >> vec2<u32>(level)) > vec2<u32>(2u)); level++) {}
    let from_texel = first >> vec2<u32>(level);
    let to_texel = end >> vec2<u32>(level);
    var far = 1.0;
    for (var ty = from_texel.y; ty <= to_texel.y; ty++) {
        for (var tx = from_texel.x; tx <= to_texel.x; tx++) {
            far = min(far, textureLoad(pyramid, vec2<u32>(tx, ty), level).x);
        }
    }
    return near < far;
}

fn push_node(queue: u32, copy: u32, node: u32) {
    let at = atomicAdd(&state[queue], 1u);
    if (at < p.room.x) {
        work[queue * p.room.x + at] = vec2<u32>(copy, node);
    }
}

// Tests a node; what is left of it goes on: inner nodes to a queue, the clusters of a leaf to their list.
fn visit(copy: u32, node: u32, queue: u32) {
    let c = copies[copy];
    let item = item_at(c.info.x);
    let view = item.first.w;
    let at = item.mesh.x + node * 3u;
    let more = tables[at + 2u];
    let inner = more.z != 0u;
    let error = rough(view, c, bitcast<vec4<f32>>(tables[at]), bitcast<f32>(more.x));
    // Rounding must not lose a group below a node, so inner nodes give way a little.
    if (error <= select(1.0, 0.999, inner)) {
        return;
    }
    let flags = item.more.x;
    if ((flags & LOOSE) == 0u) {
        let bounds = bitcast<vec4<f32>>(tables[at + 1u]);
        let center = placed(c, bounds.xyz);
        let radius = bounds.w * bitcast<f32>(c.info.y) + bitcast<f32>(item.more.y);
        if (outside(view, center, radius)) {
            return;
        }
        if ((flags & CAMERA) != 0u && hidden(center, radius)) {
            if (p.step.x == 0u) {
                push_node(HIDDEN_NODES, copy, node);
            }
            return;
        }
    }
    if (inner) {
        push_node(queue, copy, node);
        return;
    }
    let group = tables[item.mesh.y + more.w * 2u + 1u];
    atomicMax(&wanted[group.w], bitcast<u32>(error));
    if (group.y == NONE) {
        return;
    }
    let first = atomicAdd(&state[CLUSTERS + p.step.x], group.z);
    let list = p.room.x * 3u + p.step.x * p.room.y;
    for (var i = 0u; i < group.z && first + i < p.room.y; i++) {
        work[list + first + i] = vec2<u32>(copy, (more.w << 5u) | i);
    }
}

@compute @workgroup_size(64)
fn place(@builtin(global_invocation_id) id: vec3<u32>) {
    let copy = id.x;
    if (copy >= p.counts.x) {
        return;
    }
    // The item this copy belongs to.
    var low = 0u;
    var high = p.counts.y;
    while (high - low > 1u) {
        let middle = (low + high) / 2u;
        if (items[middle * 3u].z <= copy) {
            low = middle;
        } else {
            high = middle;
        }
    }
    let item = item_at(low);
    var word = item.first.x;
    if ((word & 0x80000000u) != 0u) {
        word += copy - item.first.z;
        spark_load_object(word, p.eye.xyz, (item.more.x & CAMERA) != 0u);
    } else {
        object.model = spark_objects[word & SPARK_SLOT].model;
    }
    let m = object.model;
    let scale = sqrt(max(dot(m[0].xyz, m[0].xyz), max(dot(m[1].xyz, m[1].xyz), dot(m[2].xyz, m[2].xyz))));
    if (scale <= 0.0) {
        return;
    }
    copies[copy] = Copy(
        array<vec4<f32>, 3>(
            vec4<f32>(m[0].x, m[1].x, m[2].x, m[3].x), vec4<f32>(m[0].y, m[1].y, m[2].y, m[3].y), vec4<f32>(m[0].z, m[1].z, m[2].z, m[3].z),
        ),
        vec4<u32>(low, bitcast<u32>(scale), word, 0u),
    );
    visit(copy, item.mesh.z, 0u);
}

@compute @workgroup_size(64)
fn walk(@builtin(global_invocation_id) id: vec3<u32>) {
    let queue = p.step.y;
    if (id.x >= min(atomicLoad(&state[queue]), p.room.x)) {
        return;
    }
    let entry = work[queue * p.room.x + id.x];
    let item = item_at(copies[entry.x].info.x);
    let more = tables[item.mesh.x + entry.y * 3u + 2u];
    for (var i = 0u; i < more.z; i++) {
        visit(entry.x, more.y + i, 1u - queue);
    }
}

// The nodes the old depth had hidden.
@compute @workgroup_size(64)
fn again(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= min(atomicLoad(&state[HIDDEN_NODES]), p.room.x)) {
        return;
    }
    let entry = work[HIDDEN_NODES * p.room.x + id.x];
    visit(entry.x, entry.y, 0u);
}

@compute @workgroup_size(64)
fn cull(@builtin(global_invocation_id) id: vec3<u32>) {
    let late = p.step.x;
    if (id.x >= min(atomicLoad(&state[CLUSTERS + late]), p.room.y)) {
        return;
    }
    let entry = work[p.room.x * 3u + late * p.room.y + id.x];
    let c = copies[entry.x];
    let item = item_at(c.info.x);
    let view = item.first.w;
    let group = item.mesh.y + (entry.y >> 5u) * 2u;
    let own = tables[group + 1u];
    let at = own.y + (entry.y & 31u) * 4u;
    let about = pages[at + 3u];
    if (rough(view, c, bitcast<vec4<f32>>(tables[group]), bitcast<f32>(own.x)) <= 1.0) {
        return;
    }
    if (about.y != NONE) {
        let finer = item.mesh.y + about.y * 2u;
        let below = tables[finer + 1u];
        // The finer group answers the same question with the same numbers, so one of the two is always drawn.
        if (below.y != NONE && rough(view, c, bitcast<vec4<f32>>(tables[finer]), bitcast<f32>(below.x)) > 1.0) {
            return;
        }
    }
    let flags = item.more.x;
    let camera = (flags & CAMERA) != 0u;
    if ((flags & LOOSE) == 0u) {
        let bounds = bitcast<vec4<f32>>(pages[at]);
        let center = placed(c, bounds.xyz);
        let radius = bounds.w * bitcast<f32>(c.info.y) + bitcast<f32>(item.more.y);
        if (outside(view, center, radius)) {
            return;
        }
        if ((flags & CONES) != 0u) {
            let cone = unpack4x8snorm(pages[at + 2u].y);
            let axis = vec3<f32>(dot(c.rows[0].xyz, cone.xyz), dot(c.rows[1].xyz, cone.xyz), dot(c.rows[2].xyz, cone.xyz));
            let to = center - views[view].eye.xyz;
            // Where the normals point everywhere the axis is zero, and nothing may pass.
            if (dot(to, axis) > (cone.w * length(to) + radius) * bitcast<f32>(c.info.y)) {
                return;
            }
        }
        if (camera && hidden(center, radius)) {
            if (late == 0u) {
                let place = atomicAdd(&state[CLUSTERS + 1u], 1u);
                if (place < p.room.y) {
                    work[p.room.x * 3u + p.room.y + place] = entry;
                }
            }
            return;
        }
    }
    let place = atomicAdd(&state[VISIBLE], 1u);
    if (place >= p.room.z) {
        return;
    }
    let triangles = (about.x >> 8u) & 0xffu;
    let before = atomicAdd(&state[BATCHES + late * p.counts.z + item.mesh.w], triangles);
    visible[place] = vec4<u32>(c.info.z, at, c.info.x, before);
    let counter = COUNTERS + select(2u, 0u, camera);
    atomicAdd(&state[counter], 1u);
    atomicAdd(&state[counter + 1u], triangles);
    if (late == 1u) {
        atomicAdd(&state[COUNTERS + 4u], 1u);
    }
}

// ─── Between the steps ───

fn dispatch(count: u32) {
    args[0] = (count + 63u) / 64u;
    args[1] = 1u;
    args[2] = 1u;
}

@compute @workgroup_size(1)
fn before_walk() {
    let count = atomicLoad(&state[p.step.y]);
    atomicMax(&state[COUNTERS + 6u], count);
    dispatch(min(count, p.room.x));
    atomicStore(&state[1u - p.step.y], 0u);
}

@compute @workgroup_size(1)
fn before_again() {
    dispatch(min(atomicLoad(&state[HIDDEN_NODES]), p.room.x));
    atomicStore(&state[0], 0u);
}

@compute @workgroup_size(1)
fn before_cull() {
    dispatch(min(atomicLoad(&state[CLUSTERS + p.step.x]), p.room.y));
}

// Every batch gets its own run of indices.
@compute @workgroup_size(1)
fn before_indices() {
    let late = p.step.x;
    let batches = p.counts.z;
    let words = p.counts.w;
    let count = min(atomicLoad(&state[VISIBLE]), p.room.z);
    var from_cluster = 0u;
    var next = 0u;
    if (late == 0u) {
        atomicStore(&state[VISIBLE_FIRST], count);
    } else {
        from_cluster = atomicLoad(&state[VISIBLE_FIRST]);
        next = atomicLoad(&state[TRIANGLES]);
    }
    let fresh = count - from_cluster;
    args[0] = min(fresh, 256u);
    args[1] = (fresh + 255u) / 256u;
    args[2] = 1u;
    for (var b = 0u; b < batches; b++) {
        let triangles = atomicLoad(&state[BATCHES + late * batches + b]);
        atomicStore(&state[BATCHES + (2u + late) * batches + b], next);
        let start = min(next, p.room.w);
        let at = 4u + (late * batches + b) * 5u;
        args[at] = min(triangles, p.room.w - start) * words;
        args[at + 1u] = 1u;
        args[at + 2u] = start * words;
        args[at + 3u] = 0u;
        args[at + 4u] = 0u;
        next += triangles;
    }
    // More than there is room for is only counted, so that the next frame has the room.
    atomicStore(&state[TRIANGLES], next);
}

// One workgroup for each cluster.
@compute @workgroup_size(64)
fn list(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) i: u32) {
    let late = p.step.x;
    var cluster = group.y * 256u + group.x;
    if (late == 1u) {
        cluster += atomicLoad(&state[VISIBLE_FIRST]);
    }
    if (cluster >= min(atomicLoad(&state[VISIBLE]), p.room.z)) {
        return;
    }
    let v = visible[cluster];
    let triangles = (pages[v.y + 3u].x >> 8u) & 0xffu;
    let first = pages[v.y + 2u].w;
    let batch = items[v.z * 3u + 1u].w;
    let start = atomicLoad(&state[BATCHES + (2u + late) * p.counts.z + batch]) + v.w;
    for (var t = i; t < triangles; t += 64u) {
        let place = start + t;
        if (place >= p.room.w) {
            return;
        }
        let word = pages[first + t / 4u][t & 3u];
        let corners = vec3<u32>(word & 127u, (word >> 7u) & 127u, (word >> 14u) & 127u) | vec3<u32>(cluster << 7u);
        if (p.counts.w == 3u) {
            indices[place * 3u] = corners.x;
            indices[place * 3u + 1u] = corners.y;
            indices[place * 3u + 2u] = corners.z;
        } else {
            // The three edges.
            indices[place * 6u] = corners.x;
            indices[place * 6u + 1u] = corners.y;
            indices[place * 6u + 2u] = corners.y;
            indices[place * 6u + 3u] = corners.z;
            indices[place * 6u + 4u] = corners.z;
            indices[place * 6u + 5u] = corners.x;
        }
    }
}

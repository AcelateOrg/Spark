// The same records as spark_core::particles::ComputeParticle. A zero life is an unused slot.
// The uniform and bindings are shared by the sparse birth pass and the in-place simulation.
struct Particle {
    position_age: vec4f,
    velocity_life: vec4f,
    turn: vec4f, // rotation, spin, destination slot, already at this tick
}
struct Frame {
    local_to_world: mat4x4f,
    right_size: vec4f,
    up_size: vec4f,
    start: vec4f,
    finish: vec4f,
    gravity_dt: vec4f,
    controls: vec4f, // drag multiplier, sprite columns, rows, number of incoming records
    draw: vec4u, // allocated slots, sort enabled, use the tables below, reserved
    colors: array<vec4f, 33>, // over life, sRGB
    sizes: array<vec4f, 9>, // factors over life, four each
}
// Packed Vertex: position[3], normal[3], uv[2], tangent[4], color[4]. Using vec3f fields
// directly would give the second field 16-byte alignment, not the mesh's 12-byte offset.
struct Vertex {
    position_r: vec4f,
    gb_uv: vec4f,
    tangent: vec4f,
    color: vec4f,
}
@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read_write> state: array<Particle>;
@group(0) @binding(2) var<storage, read> births: array<Particle>;
@group(0) @binding(3) var<storage, read_write> vertices: array<Vertex>;
@group(0) @binding(4) var<storage, read> ranks: array<u32>;

// Each surviving birth owns a distinct slot, including a slot released this tick. Complete
// the scatter before the next dispatch; there is no cross-workgroup barrier inside WGSL.
@compute @workgroup_size(64)
fn spawn(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= u32(frame.controls.w) { return; }
    let p = births[id.x];
    state[u32(p.turn.z)] = p;
}

fn linear(c: f32) -> f32 {
    if c <= 0.04045 { return c / 12.92; }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn corner(center: vec3f, rgb: vec3f, uv: vec2f) -> Vertex {
    return Vertex(vec4f(center, rgb.x), vec4f(rgb.yz, uv), vec4f(0.0), vec4f(1.0));
}

@compute @workgroup_size(64)
fn simulate(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if i >= frame.draw.x { return; }
    var p = state[i];
    let life = p.velocity_life.w;
    if life <= 0.0 { return; }
    // Bursts precede the tick. Rate births and a restored snapshot already include it.
    let dt = select(frame.gravity_dt.w, 0.0, p.turn.w > 0.0);
    let age = p.position_age.w + dt;
    let sorted = frame.draw.y != 0u;
    var base = i * 4u;
    if age >= life {
        state[i] = Particle();
        // Alpha output was cleared before this dispatch. Its old physical slot
        // may be occupied by another live particle in the new camera order.
        if !sorted {
            for (var k = 0u; k < 4u; k++) { vertices[base + k] = Vertex(); }
        }
        return;
    }
    if dt > 0.0 {
        let v = (p.velocity_life.xyz + frame.gravity_dt.xyz * dt) * frame.controls.x;
        p.position_age = vec4f(p.position_age.xyz + v * dt, age);
        p.velocity_life = vec4f(v, life);
        p.turn.x += p.turn.y * dt;
    }
    p.turn.w = 0.0;
    state[i] = p;

    if sorted {
        let rank = ranks[i];
        if rank >= frame.draw.x { return; }
        base = rank * 4u;
    }

    // Match the ordinary sprite shader, including sRGB fades, alpha in uv.x and the atlas.
    let age_fraction = age / life;
    var half_size = max(0.0, mix(frame.right_size.w, frame.up_size.w, age_fraction)) * 0.5;
    var rgba = frame.start + (frame.finish - frame.start) * age_fraction;
    if frame.draw.z != 0u {
        let at = age_fraction * 32.0;
        let cell = min(u32(at), 31u);
        let k = at - f32(cell);
        rgba = mix(frame.colors[cell], frame.colors[cell + 1u], k);
        half_size *= mix(frame.sizes[cell / 4u][cell % 4u], frame.sizes[(cell + 1u) / 4u][(cell + 1u) % 4u], k);
    }
    let center = (frame.local_to_world * vec4f(p.position_age.xyz, 1.0)).xyz;
    let c = cos(p.turn.x);
    let s = sin(p.turn.x);
    let x = (frame.right_size.xyz * c + frame.up_size.xyz * s) * half_size;
    let y = (frame.up_size.xyz * c - frame.right_size.xyz * s) * half_size;
    let rgb = vec3f(linear(rgba.r), linear(rgba.g), linear(rgba.b));
    let alpha = floor(clamp(rgba.a, 0.0, 1.0) * 255.0 + 0.5) * 2.0;
    let grid = vec2u(frame.controls.yz);
    let count = grid.x * grid.y;
    let cell = min(u32(age_fraction * f32(count)), count - 1u);
    let size = 1.0 / vec2f(grid);
    let uv = vec2f(vec2u(cell % grid.x, cell / grid.x)) * size + vec2f(alpha, 0.0);
    vertices[base] = corner(center - x - y, rgb, uv + vec2f(0.0, size.y));
    vertices[base + 1u] = corner(center + x - y, rgb, uv + size);
    vertices[base + 2u] = corner(center + x + y, rgb, uv + vec2f(size.x, 0.0));
    vertices[base + 3u] = corner(center - x + y, rgb, uv);
}

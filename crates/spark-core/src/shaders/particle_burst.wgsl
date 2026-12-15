// A burst is one cohort. The mesh contains immutable birth records, not frame positions.
// position / normal = world position / velocity; color.xyz = lifetime, start size, end size;
// tangent = initial angle, angular speed and atlas dimensions. The per-object record supplies
// elapsed game time and the integral of a shared acceleration, even with variable time steps.
fn vertex(v: VertexInput) -> Fragment {
    let age = object.data.x;
    let k = clamp(age / max(v.color.x, 0.01), 0.0, 1.0);
    let center = v.position + v.normal * age + object.data.yzw;
    let theta = v.tangent.x + v.tangent.y * age;
    let c = cos(theta);
    let s = sin(theta);
    let right = vec3<f32>(frame.view[0].x, frame.view[1].x, frame.view[2].x);
    let up = vec3<f32>(frame.view[0].y, frame.view[1].y, frame.view[2].y);
    let radius = max(0.0, mix(v.color.y, v.color.z, k)) * 0.5;
    let corner = vec2<f32>(v.uv.x * 2.0 - 1.0, 1.0 - v.uv.y * 2.0) * radius;
    var w = v;
    w.position = center + (right * c + up * s) * corner.x + (up * c - right * s) * corner.y;
    w.normal = vec3<f32>(0.0, 1.0, 0.0);
    w.tangent = vec4<f32>(0.0);
    let grid = max(v.tangent.zw, vec2<f32>(1.0));
    let cell = min(floor(k * (grid.x * grid.y)), grid.x * grid.y - 1.0);
    w.uv = (vec2<f32>(cell % grid.x, floor(cell / grid.x)) + v.uv) / grid;
    return default_vertex(w);
}

fn fragment(f: Fragment) -> vec4<f32> {
    let rgba = textureSample(base_texture, base_sampler, f.uv) * object.color;
    if (rgba.a < 0.004) {
        discard;
    }
    return rgba;
}

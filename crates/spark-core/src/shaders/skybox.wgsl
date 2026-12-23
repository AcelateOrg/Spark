
// ─── Skybox pass ───────────────────────────────────────────────
// Full-screen triangle drawn first in the scene pass (no depth write): every pixel not covered by
// an object shows the sky in its view direction.

struct SkyOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn sky_vs(@builtin(vertex_index) i: u32) -> SkyOut {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    let ndc = uv * 2.0 - 1.0;
    var o: SkyOut;
    o.clip = vec4<f32>(ndc, 1.0, 1.0);
    o.ndc = ndc;
    return o;
}

@fragment
fn sky_fs(o: SkyOut) -> @location(0) vec4<f32> {
    // From the lens alone: the near plane of a picture in a mirror is tilted.
    let at = (o.ndc + frame.proj[2].xy) / vec2<f32>(frame.proj[0][0], frame.proj[1][1]);
    let seen = select(vec3<f32>(at, -1.0), vec3<f32>(0.0, 0.0, -1.0), frame.proj[3][3] > 0.5);
    let dir = (vec4<f32>(seen, 0.0) * frame.view).xyz;
    var rgb = sky_color(dir, 0.0);
    // Lamps glow in the fog against the sky too: the ray runs to where the fog is full.
    if (frame.fog.w > 0.0) {
        rgb = rgb + fog_lights(normalize(dir) * frame.fog.y) * frame.fog.w;
    }
    let ray = normalize(dir) * frame.camera.y;
    return vec4<f32>(spark_under_water(local_fog(rgb, ray), ray), 1.0);
}

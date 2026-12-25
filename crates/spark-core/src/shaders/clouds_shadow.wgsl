// The light that gets through the clouds, for every place on the plane of their lower side.
@fragment
fn cloud_shadow_fs(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let size = f32(textureDimensions(cloud_weather).x);
    let uv = at.xy / size - 0.5;
    let xz = clouds_in.shadow.xy + uv * clouds_in.shadow.z;
    let to_sun = clouds_in.to_sun.xyz;
    let deep = (clouds_in.layer.y - clouds_in.layer.x) / max(to_sun.y, 0.08);
    let step = deep / 14.0;
    // Under the camera the world is as good as flat; the curve is taken out so the plane stays a plane.
    let start = vec3<f32>(xz.x, clouds_in.layer.x - clouds_in.camera.w - dot(xz, xz) / (2.0 * CLOUD_PLANET), xz.y);
    var depth = 0.0;
    for (var i = 0; i < 14; i = i + 1) {
        depth = depth + cloud_density(start + to_sun * (step * (f32(i) + 0.5)), 60.0, false) * step;
    }
    return vec4<f32>(exp(-depth * 0.35), 0.0, 0.0, 1.0);
}

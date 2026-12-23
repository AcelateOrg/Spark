
struct HairPixel {
    // Two passes meet at the same depth.
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) tangent: vec3<f32>,
    @location(2) along: f32,
    @location(3) cover: f32,
    @location(4) @interpolate(flat) strand: u32,
};

@vertex
fn hair_vs(@builtin(vertex_index) vertex: u32, @builtin(instance_index) strand: u32) -> HairPixel {
    let e = hair_edge(vertex, strand);
    return HairPixel(hair.clip * vec4<f32>(e.world, 1.0), e.world, e.tangent, e.along, e.cover, strand);
}

fn hair_gauss(width: f32, x: f32) -> f32 {
    return exp(-0.5 * x * x / (width * width)) / (2.5066283 * width);
}

fn hair_fresnel(cosine: f32) -> f32 {
    // A hair bends light by 1.55.
    let m = 1.0 - clamp(cosine, 0.0, 1.0);
    let m2 = m * m;
    return 0.0465 + 0.9535 * m2 * m2 * m;
}

// Light of one lamp that a strand sends to the eye: the highlight on its scales, the light through it, the colored
// highlight from its far side (Marschner 2003 as Karis, "Physically Based Hair Shading in Unreal", 2016 fits it), and what goes around between the
// strands. `open` = how little hair lies between the point and the lamp.
fn hair_light(l: vec3<f32>, v: vec3<f32>, t: vec3<f32>, base: vec3<f32>, open: f32) -> vec3<f32> {
    let sin_l = clamp(dot(t, l), -1.0, 1.0);
    let sin_v = clamp(dot(t, v), -1.0, 1.0);
    let cos_d = max(cos(0.5 * abs(asin(sin_v) - asin(sin_l))), 0.05);
    let lp = l - t * sin_l;
    let vp = v - t * sin_v;
    let cos_phi = clamp(dot(lp, vp) / sqrt(dot(lp, lp) * dot(vp, vp) + 1e-4), -1.0, 1.0);
    let cos_half = sqrt(clamp(0.5 + 0.5 * cos_phi, 0.0, 1.0));
    let width = max(hair.shade.x * hair.shade.x, 0.01);
    let shift = -hair.shade.y;
    let n = 1.19 / cos_d + 0.36 * cos_d;
    let sum = sin_l + sin_v;
    // R: off the surface, white.
    let sa = sin(-2.0 * shift);
    let ca = cos(-2.0 * shift);
    let moved = 2.0 * sa * (ca * cos_half * sqrt(max(1.0 - sin_v * sin_v, 0.0)) + sa * sin_v);
    let vol = dot(v, l);
    var s = vec3<f32>(hair_gauss(max(width * 1.4142136 * cos_half, 0.02), sum - moved) * 0.25 * cos_half
        * hair_fresnel(sqrt(clamp(0.5 + 0.5 * vol, 0.0, 1.0))) * hair.scatter.w);
    // TT: through it, the glow of hair against the light.
    let a = 1.0 / n;
    let h = cos_half * (1.0 + a * (0.6 - 0.8 * cos_phi));
    let f = 1.0 - hair_fresnel(cos_d * sqrt(clamp(1.0 - h * h, 0.0, 1.0)));
    let through = pow(base, vec3<f32>(0.5 * sqrt(max(1.0 - h * h * a * a, 0.0)) / cos_d));
    s += hair.scatter.rgb * through * (hair_gauss(width * 0.5, sum - shift) * exp(-3.65 * cos_phi - 3.98) * f * f);
    // TRT: in, off the far side and out, colored.
    let g = hair_fresnel(cos_d * 0.5);
    let twice = pow(base, vec3<f32>(0.8 / cos_d));
    s += twice * (hair_gauss(width * 2.0, sum - 4.0 * shift) * exp(17.0 * cos_phi - 16.78) * (1.0 - g) * (1.0 - g) * g * hair.scatter.w);
    // The rest wanders from strand to strand and takes their color on the way.
    let side = normalize(v - t * sin_v + vec3<f32>(1e-5));
    let wrapped = clamp((dot(side, l) + 1.0) * 0.25, 0.0, 1.0);
    let luma = max(dot(base, vec3<f32>(0.2126, 0.7152, 0.0722)), 1e-3);
    let deep = pow(base / luma, vec3<f32>(1.0 - open));
    s += hair.scatter.rgb * sqrt(base) * deep * (wrapped / PI);
    return s * (PI * open);
}

// Light lost on `thick` metres through the hair.
fn hair_through(thick: f32) -> f32 {
    return exp(-60.0 * hair.shade.z * max(thick, 0.0));
}

fn hair_sun_shadow(p: vec3<f32>, turn: mat2x2<f32>) -> f32 {
    if (frame.shadow.x < 0.5) {
        return 1.0;
    }
    let depth = -(frame.view * vec4<f32>(p, 1.0)).z;
    var layer = 0u;
    for (var i = 0u; i + 1u < frame.shadow_count.x; i = i + 1u) {
        if (depth > frame.shadow_splits[i]) {
            layer = i + 1u;
        }
    }
    let m = frame.shadow_cascades[layer];
    let c4 = m * vec4<f32>(p, 1.0);
    let c = c4.xyz / c4.w;
    let uv = vec2<f32>(c.x * 0.5 + 0.5, 0.5 - c.y * 0.5);
    if (uv.x <= 0.0 || uv.y <= 0.0 || uv.x >= 1.0 || uv.y >= 1.0 || c.z >= 1.0) {
        return 1.0;
    }
    // Metres for a step of the map's depth.
    let metres = 1.0 / max(length(vec3<f32>(m[0].z, m[1].z, m[2].z)), 1e-9);
    let size = vec2<f32>(textureDimensions(spark_shadow_map).xy);
    var light = 0.0;
    for (var i = 0u; i < 12u; i = i + 1u) {
        let at = clamp(vec2<i32>(uv * size + turn * SPARK_POISSON[i] * 2.5), vec2<i32>(0), vec2<i32>(size) - vec2<i32>(1));
        let d = textureLoad(spark_shadow_map, at, i32(layer), 0);
        light += hair_through((c.z - d) * metres - frame.shadow_offsets[layer] * 0.7);
    }
    let fade = smoothstep(frame.shadow.w * 0.8, frame.shadow.w, distance(p, frame.camera_pos.xyz));
    return mix(light / 12.0, 1.0, fade);
}

fn hair_lamp_shadow(li: Light, p: vec3<f32>, turn: mat2x2<f32>) -> f32 {
    if (frame.light_shadow.x < 0.5 || li.params.y < 0.5) {
        return 1.0;
    }
    let face = spark_lamp_face(spark_lamp_face_index(li, p));
    let c4 = face.view_proj * vec4<f32>(p, 1.0);
    if (c4.w <= 1e-5) {
        return 1.0;
    }
    let uv = vec2<f32>(c4.x / c4.w * 0.5 + 0.5, 0.5 - c4.y / c4.w * 0.5);
    let texel = face.info.x;
    let pixels = vec2<f32>(textureDimensions(spark_light_shadow_map).xy);
    let far = max(li.position.w, 0.2);
    let bias = 2.0 * texel * face.info.y * c4.w;
    var light = 0.0;
    for (var i = 0u; i < 8u; i = i + 1u) {
        let inside = clamp(uv + turn * SPARK_POISSON[i] * (2.0 * texel), vec2<f32>(texel * 0.5), vec2<f32>(1.0 - texel * 0.5));
        let d = textureLoad(spark_light_shadow_map, vec2<i32>((face.tile.xy + inside * face.tile.z) * pixels), i32(face.tile.w), 0);
        let blocker = 0.05 / max(1.0 - d * (far - 0.05) / far, 1e-5);
        light += hair_through(c4.w - blocker - bias);
    }
    return light / 8.0;
}

struct HairOut {
    @location(0) color: vec4<f32>,
    @builtin(sample_mask) mask: u32,
};

// Which samples of the pixel the strand covers.
fn hair_mask(p: HairPixel) -> u32 {
    let samples = u32(hair.shade.w);
    let strand = f32(hair_roots[p.strand].seed & 0xffffu) / 65536.0;
    var chance = strand;
    if (hair.counts.w > 0u || samples > 1u) {
        // Something gathers the noise: another part of the strands in every frame, or in every sample.
        chance = fract(strand + spark_hash3u(u32(p.clip.x), u32(p.clip.y), hair.counts.w));
    }
    let count = u32(p.cover * f32(samples) + chance);
    let begin = spark_pcg(p.strand ^ (u32(p.clip.x) * 31u + u32(p.clip.y) * 17u)) % samples;
    var mask = 0u;
    for (var i = 0u; i < min(count, samples); i = i + 1u) {
        mask |= 1u << ((begin + i) % samples);
    }
    return mask;
}

fn hair_shade(p: HairPixel) -> vec4<f32> {
    let root = hair_roots[p.strand];
    let tint = unpack4x8unorm(root.tint);
    let varied = 1.0 + hair.color.w * (tint.a * 2.0 - 1.0);
    var base = mix(hair.color.rgb, hair.tip.rgb, p.along) * srgb_to_linear(tint.rgb) * varied;
    let t = normalize(p.tangent);
    // The perspective is in `eye`; a flat picture looks the same way everywhere.
    let v = normalize(select(hair.eye.xyz, hair.eye.xyz - p.world, hair.eye.w > 0.5));
    let n = normalize(v - t * dot(v, t) + vec3<f32>(1e-5));
    let debug = u32(frame.ibl.w + 0.5);
    if (debug != 0u && debug != 5u) {
        return vec4<f32>(debug_view(debug, p.world, n, base, 0.0, hair.shade.x), 1.0);
    }
    base = clamp(select(base, vec3<f32>(0.6), debug == 5u), vec3<f32>(0.002), vec3<f32>(0.98));
    let turn = spark_disk_rotation(p.world);
    let l = normalize(-frame.sun_dir.xyz);
    var rgb = vec3<f32>(0.0);
    if ((u32(frame.sun_dir.w) & hair.counts.z) != 0u && dot(frame.sun_color.rgb, vec3<f32>(1.0)) > 0.0) {
        let open = hair_sun_shadow(p.world, turn);
        if (open > 0.002) {
            rgb += frame.sun_color.rgb * cloud_shadow(p.world) * spark_sun_in_water(p.world) * hair_light(l, v, t, base, open);
        }
    }
    let cluster = cluster_light_range(p.world);
    for (var k = 0u; k < cluster.y; k = k + 1u) {
        let li = lights[clusters[cluster.x + k]];
        let to_light = li.position.xyz - p.world;
        let dist = length(to_light);
        let x = dist / li.position.w;
        if (x >= 1.0 || (li.extra.x & hair.counts.z) == 0u) {
            continue;
        }
        let ldir = to_light / max(dist, 0.0001);
        let window = 1.0 - x * x;
        var att = window * window / (1.0 + 4.0 * x * x);
        if (li.color.w > 1.5) {
            // A rectangle shines ahead, by its size.
            let area = 4.0 * li.right.w * bitcast<f32>(li.extra.w);
            att = window * window * max(dot(-ldir, li.direction.xyz), 0.0) * area / (area + PI * dist * dist);
        } else if (li.color.w > 0.5) {
            att = att * smoothstep(li.direction.w, li.params.x, dot(-ldir, li.direction.xyz));
        }
        if (att <= 0.0) {
            continue;
        }
        let open = hair_lamp_shadow(li, p.world, turn);
        rgb += li.color.rgb * spark_lamp_picture(li, -ldir) * att * hair_light(ldir, v, t, base, open);
    }
    // Light from all around reaches the tips, and less of it the skin.
    var around = ambient_light(n);
    if (frame.sky.z > 0.0 && frame.ibl.x > 0.0) {
        around = ibl_diffuse(n) * frame.sky.z;
    }
    let bounced = probe_irradiance(p.world, n);
    around = mix(around, bounced.rgb, bounced.a);
    let closed = mix(1.0, 0.3 + 0.7 * p.along, clamp(hair.shade.z, 0.0, 1.0));
    rgb += around * base * closed;
    return vec4<f32>(apply_fog(rgb, p.world), 1.0);
}

// Where the strands are, before any light is worked out: hair lies in many layers and only the first one is seen.
@fragment
fn hair_depth_fs(p: HairPixel) -> HairOut {
    let mask = hair_mask(p);
    if (mask == 0u) {
        discard;
    }
    return HairOut(vec4<f32>(0.0), mask);
}

@fragment
fn hair_fs(p: HairPixel) -> HairOut {
    let mask = hair_mask(p);
    if (mask == 0u) {
        discard;
    }
    return HairOut(hair_shade(p), mask);
}

// The views of the geometry: every strand counts, also the ones thinner than a pixel.
@fragment
fn hair_flat_fs(p: HairPixel) -> @location(0) vec4<f32> {
    return vec4<f32>(0.05, 0.012, 0.004, 1.0);
}

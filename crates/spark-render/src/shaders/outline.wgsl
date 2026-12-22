// Outlines: a mask of the outlined objects, the way to the closest mask pixel along each row, then the line itself.

struct Outline {
    view_proj: mat4x4<f32>,
    // Size of the mask, how much closer the depth buffer may be before an object counts as hidden: a share and a step.
    size: vec4<f32>,
};

@group(0) @binding(0) var<uniform> outline: Outline;
@group(0) @binding(1) var scene_depth: texture_depth_2d;
@group(0) @binding(2) var mask: texture_2d<f32>;
@group(0) @binding(3) var steps: texture_2d<f32>;

// Widest line, pixels. The mask keeps a width as a part of it.
const REACH: i32 = 48;

struct Solid {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) color: vec4<f32>,
    @location(1) @interpolate(flat) through: f32,
};

@vertex
fn mask_vs(
    @location(0) position: vec3<f32>,
    @location(1) m0: vec4<f32>, @location(2) m1: vec4<f32>, @location(3) m2: vec4<f32>, @location(4) m3: vec4<f32>,
    @location(5) color: vec4<f32>, @location(6) through: vec4<f32>,
) -> Solid {
    var s: Solid;
    s.clip = outline.view_proj * (mat4x4<f32>(m0, m1, m2, m3) * vec4<f32>(position, 1.0));
    s.color = color;
    s.through = through.x;
    return s;
}

@fragment
fn mask_fs(s: Solid) -> @location(0) vec4<f32> {
    if (s.through < 0.5) {
        let at = vec2<i32>(s.clip.xy / outline.size.xy * vec2<f32>(textureDimensions(scene_depth)));
        // Reversed depth: larger is closer.
        if (s.clip.z * (1.0 + outline.size.z) + outline.size.w < textureLoad(scene_depth, at, 0)) {
            discard;
        }
    }
    return s.color;
}

@vertex
fn full_vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

fn width_at(p: vec2<i32>) -> f32 {
    return textureLoad(mask, p, 0).a * f32(REACH);
}

// Steps to the closest mask pixel in this row, in 0..1 (0 = none in reach).
@fragment
fn rows_fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let last = vec2<i32>(outline.size.xy) - vec2<i32>(1);
    for (var d = 0; d <= REACH; d = d + 1) {
        for (var side = -1; side <= 1; side = side + 2) {
            let x = p.x + d * side;
            if (x >= 0 && x <= last.x && width_at(vec2<i32>(x, p.y)) + 1.0 > f32(d) && width_at(vec2<i32>(x, p.y)) > 0.0) {
                return vec4<f32>(f32(d * side + REACH + 1) / 255.0, 0.0, 0.0, 1.0);
            }
        }
    }
    return vec4<f32>(0.0);
}

@fragment
fn line_fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    // The target can be a part of a larger image: `size` holds the mask, its corner comes in through the viewport.
    let p = vec2<i32>(pos.xy - outline_corner.xy);
    let last = vec2<i32>(outline.size.xy) - vec2<i32>(1);
    if (any(p < vec2<i32>(0)) || any(p > last) || width_at(p) > 0.0) {
        discard;
    }
    var best = 1e9;
    var color = vec4<f32>(0.0);
    for (var dy = -REACH; dy <= REACH; dy = dy + 1) {
        let y = p.y + dy;
        if (y < 0 || y > last.y || f32(dy * dy) >= best) {
            continue;
        }
        let step = i32(textureLoad(steps, vec2<i32>(p.x, y), 0).r * 255.0 + 0.5);
        if (step == 0) {
            continue;
        }
        let at = vec2<i32>(p.x + step - REACH - 1, y);
        let hit = textureLoad(mask, at, 0);
        let d = f32((at.x - p.x) * (at.x - p.x) + dy * dy);
        let cover = clamp(hit.a * f32(REACH) + 0.5 - sqrt(d), 0.0, 1.0);
        if (d < best && cover > 0.0) {
            best = d;
            color = vec4<f32>(hit.rgb * hit.rgb, cover);
        }
    }
    if (color.a <= 0.0) {
        discard;
    }
    return color;
}

@group(1) @binding(0) var<uniform> outline_corner: vec4<f32>;

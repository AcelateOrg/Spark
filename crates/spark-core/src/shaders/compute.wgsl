
struct RunInfo {
    size: vec4<u32>,   // xyz = what the game asked for with `shader:run(x, y, z)`
    time: f32,         // seconds since the game started
    delta: f32,        // length of the frame, seconds
    frame: u32,
    spark_pad: u32,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var texture1: texture_2d<f32>;
@group(0) @binding(2) var texture2: texture_2d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;
@group(0) @binding(4) var nearest_sampler: sampler;
@group(0) @binding(5) var<storage, read_write> buffer1: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read_write> buffer2: array<vec4<f32>>;
@group(0) @binding(7) var<storage, read_write> buffer3: array<vec4<f32>>;
@group(0) @binding(8) var<storage, read_write> buffer4: array<vec4<f32>>;
@group(0) @binding(9) var output: texture_storage_2d<rgba16float, write>;
@group(0) @binding(10) var<uniform> run: RunInfo;

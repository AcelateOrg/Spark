//! wgpu gives a device ray queries only against a promise made in unsafe code. The renderer forbids unsafe code, so the
//! promise lives here, alone.
#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks)]

/// The token for a device with `features`: the promise when they ask for ray queries, nothing otherwise.
pub fn token(features: wgpu::Features) -> wgpu::ExperimentalFeatures {
    if !features.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY) {
        return wgpu::ExperimentalFeatures::disabled();
    }
    // SAFETY: the promise is to accept bugs of an unfinished wgpu feature. The renderer uses only what wgpu itself
    // checks (validated shaders, buffers and acceleration structures, no passthrough), and only on adapters that offer
    // it; `graphics.rt_*` is off until a game turns it on.
    unsafe { wgpu::ExperimentalFeatures::enabled() }
}

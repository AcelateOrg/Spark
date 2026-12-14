//! GPU bring-up: adapter / device selection and building every long-lived GPU resource of the renderer.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use spark_core::shader::COPY_POST;
use spark_core::{Color, ImageData, Mat4, ShaderData, Vertex};
use wgpu::util::DeviceExt;

use crate::assets::*;
use crate::canvas::*;
use crate::consts::*;
use crate::gpu_util::*;
use crate::lighting::*;
use crate::limits::{self, AdapterCaps, GpuProfile};
use crate::renderer::*;
use crate::shaders::*;
use crate::stats::*;
use crate::uniforms::*;

impl Renderer {
    /// A renderer on its own device (window or headless): it installs the device's callbacks itself.
    ///
    /// The instance is borrowed, not taken: a caller that is rebuilding over a device loss keeps its own instance
    /// when this fails (a refused device builds no resource at all).
    pub(crate) fn build(
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        Self::build_with(instance, adapter, device, queue, width, height, None)
    }

    /// `lost`: the flag of a device shared with others (its callbacks are already installed); `None` installs them.
    pub(crate) fn build_with(
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
        lost: Option<Arc<AtomicBool>>,
    ) -> Result<Self, String> {
        // The whole 3D path depends on a storage instance buffer, so a device that cannot grant it is refused before
        // a single GPU resource is built (no constructor panics; the caller reports the code and the numbers).
        let granted_limits = device.limits();
        let ai = adapter.get_info();
        check_device(ai.backend, &granted_limits)?;
        let info = GpuInfo {
            name: ai.name.clone(),
            backend: format!("{:?}", ai.backend),
            device_type: format!("{:?}", ai.device_type),
            driver: format!("{} {}", ai.driver, ai.driver_info).trim().to_string(),
        };
        // The profile a device runs with is what its granted limits say: a GL adapter or an adapter below the
        // WebGL2 baseline gets the limited profile, every other adapter native (WebGPU default or raised) limits.
        let gpu_profile = GpuProfile::of(ai.backend, &granted_limits);
        limits::log_limits(gpu_profile, &granted_limits);
        let device_lost = lost.unwrap_or_else(|| watch_device(&device));

        // HDR scene (values above 1 survive until tonemapping / bloom) where the GPU can render,
        // blend and filter half floats; 8-bit sRGB otherwise (some GLES devices).
        let hdr = adapter.get_texture_format_features(HDR_FORMAT);
        let hdr_ok = hdr.allowed_usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING)
            && hdr.flags.contains(wgpu::TextureFormatFeatureFlags::FILTERABLE | wgpu::TextureFormatFeatureFlags::BLENDABLE);
        let scene_format = if hdr_ok { HDR_FORMAT } else { COLOR_FORMAT };
        // Without TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES on the device only the spec's 1x / 4x are valid,
        // whatever the adapter reports (2x on NVIDIA / Vulkan: texture creation fails, then a panic).
        let specific = device.features().contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES);
        let adapter_formats = [COLOR_FORMAT, DEPTH_FORMAT, scene_format]
            .into_iter()
            .map(|f| {
                let mut flags = adapter.get_texture_format_features(f).flags;
                if !specific {
                    flags.remove(
                        wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X2
                            | wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X8
                            | wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X16,
                    );
                }
                (f, flags)
            })
            .collect::<HashMap<_, _>>();
        let frame_size = size_of::<FrameUniform>() as u64;
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let fs = wgpu::ShaderStages::FRAGMENT;
        // On a device granting exactly three storage buffers, both stages see objects and
        // lights. The third slot holds the draw list in the vertex stage and the cluster
        // grid in the fragment stage. Keep the broader custom-shader layout on other GPUs.
        let tight_storage = granted_limits.max_storage_buffers_per_shader_stage == STORAGE_BUFFERS;

        let depth_entry = |binding: u32, multisampled: bool, visibility: wgpu::ShaderStages| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled,
            },
            count: None,
        };
        let frame_layout = bind_group_layout(
            &device,
            "spark frame",
            &[
                uniform_entry(0, false, frame_size, vf),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: vf,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: vf,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: fs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                    count: None,
                },
                sampler_entry(4, fs),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: vf,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                light_entry(vf),
                // Image-based lighting of the scene sky (see `ibl.rs` and `sky.wgsl`):
                // irradiance cube, GGX-prefiltered specular cube, split-sum BRDF LUT.
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: fs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: fs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                    count: None,
                },
                texture_entry(9, fs),
                cluster_entry(if tight_storage { fs } else { vf }),
                // Screen-space reflection history: last frame's color and depth (see `ssr.rs`).
                texture_entry(crate::ssr::SSR_COLOR_BINDING, fs),
                depth_entry(crate::ssr::SSR_DEPTH_BINDING, false, fs),
                // Projected decals: their records and their images (see `decals.rs`).
                uniform_entry(crate::decals::DECAL_BUFFER_BINDING, false, crate::decals::BUFFER_SIZE, fs),
                wgpu::BindGroupLayoutEntry {
                    binding: crate::decals::DECAL_TEXTURE_BINDING,
                    visibility: fs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                // Screen-space GI of the previous frame, gathered and blurred at half resolution (see `ssgi.rs`).
                texture_entry(crate::ssgi::GI_BINDING, fs),
                // This frame's opaque scene color copy, refracted by transmissive surfaces (see `transmission.rs`).
                texture_entry(crate::transmission::TRANSMISSION_BINDING, fs),
                // Diffuse irradiance probe volume (`gi_probes.rs`), read with `textureLoad` in `sky.wgsl`.
                uniform_entry(crate::gi_probes::GI_BOXES_BINDING, false, crate::gi_probes::BOX_BYTES, fs),
                wgpu::BindGroupLayoutEntry {
                    binding: crate::gi_probes::PROBES_BINDING,
                    visibility: fs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                    count: None,
                },
                // Reflection probes: their box records and their prefiltered cubes (see `probes.rs`).
                uniform_entry(crate::probes::PROBE_BUFFER_BINDING, false, crate::probes::BUFFER_SIZE, fs),
                wgpu::BindGroupLayoutEntry {
                    binding: crate::probes::PROBE_CUBE_BINDING,
                    visibility: fs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::CubeArray,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        );
        // Group 1: stable object slots and the draw-order list mapping instance_index to a slot.
        let object_layout = bind_group_layout(
            &device,
            "spark objects",
            &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: vf,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: if tight_storage { wgpu::ShaderStages::VERTEX } else { vf },
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        );
        // Base texture, its sampler and the material normal map (2D canvas uses only the first two).
        let texture_layout = bind_group_layout(
            &device,
            "spark texture",
            &[texture_entry(0, fs), sampler_entry(1, fs), texture_entry(2, fs), texture_entry(3, fs), texture_entry(4, fs)],
        );
        let shader_layout = bind_group_layout(
            &device,
            "spark shader resources",
            &[uniform_entry(0, false, 0, vf), texture_entry(1, vf), texture_entry(2, vf), sampler_entry(3, vf), sampler_entry(4, vf)],
        );
        let post_layout = bind_group_layout(
            &device,
            "spark post",
            &[
                uniform_entry(0, false, frame_size, vf),
                texture_entry(1, fs),
                sampler_entry(2, fs),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: fs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                uniform_entry(4, false, size_of::<PassUniform>() as u64, fs),
                // Opaque scene and previous reactive mask. Non-temporal effects do not sample either.
                texture_entry(5, fs),
                texture_entry(6, fs),
            ],
        );

        let frame_buffer = uniform_buffer(&device, "spark frame", frame_size);
        let lights_buffer = light_buffer(&device);
        let clusters_buffer = cluster_buffer(&device);
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("spark shadow sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_dummy = shadow_map(&device, 1, 1);
        let light_shadow_dummy = light_shadow_map(&device, 1, 1);
        let sky_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("spark sky sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let mip_gen = crate::mips::MipGen::new(&device, scene_format);
        let sky_dummy = upload_cube(&device, &queue, &mip_gen, &std::array::from_fn(|_| ImageData::solid(Color::WHITE)));
        // Prefiltered sky maps: Rgba16Float when the device can filter it (HDR skies survive),
        // plain Rgba8Unorm otherwise, with the reason logged once.
        let ibl_features = adapter.get_texture_format_features(HDR_FORMAT);
        let ibl_hdr = ibl_features.allowed_usages.contains(wgpu::TextureUsages::TEXTURE_BINDING)
            && ibl_features.flags.contains(wgpu::TextureFormatFeatureFlags::FILTERABLE);
        let ibl_format = if ibl_hdr {
            HDR_FORMAT
        } else {
            log::info!(
                "image-based lighting: this GPU cannot filter {HDR_FORMAT:?}; prefiltered sky maps use {DATA_FORMAT:?} (values above 1.0 clip)"
            );
            DATA_FORMAT
        };
        let ibl = crate::ibl::Ibl::new(&device, &queue, ibl_format);
        let ssr = crate::ssr::Ssr::new(&device, scene_format);
        let decals = crate::decals::Decals::new(&device);
        let ssgi = crate::ssgi::Ssgi::new(&device);
        let transmission = crate::transmission::Transmission::new(&device, scene_format);
        let gi_probes = crate::gi_probes::GiProbes::new(&device);
        let probes = crate::probes::Probes::new(&device, ibl.format, scene_format);
        // Uniform block of a probe capture pass: the same layout as the frame, written per cube face while the scene
        // is captured (see `capture_probe` in `scene.rs`).
        let probe_frame_buffer = uniform_buffer(&device, "spark probe frame", frame_size);
        let scene_bind_group = frame_bind_group(
            &device,
            &frame_layout,
            &frame_buffer,
            &lights_buffer,
            &clusters_buffer,
            &shadow_dummy.view,
            &shadow_sampler,
            &sky_dummy.view,
            &sky_sampler,
            &light_shadow_dummy.view,
            &ibl.diffuse.view,
            &ibl.specular.view,
            &ibl.lut,
            ssr.views(),
            (&decals.buffer, &decals.view),
            (&probes.buffer, &probes.view),
            ssgi.view(),
            transmission.view(),
            gi_probes.bindings(),
        );
        let probe_frame_bind_group = frame_bind_group(
            &device,
            &frame_layout,
            &probe_frame_buffer,
            &probes.lights,
            &probes.clusters,
            &shadow_dummy.view,
            &shadow_sampler,
            &sky_dummy.view,
            &sky_sampler,
            &light_shadow_dummy.view,
            &ibl.diffuse.view,
            &ibl.specular.view,
            &ibl.lut,
            ssr.views(),
            (&decals.buffer, &decals.view),
            (&probes.buffer, &probes.view),
            ssgi.view(),
            transmission.view(),
            gi_probes.bindings(),
        );
        let sky_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark sky"),
            bind_group_layouts: &[Some(&frame_layout)],
            immediate_size: 0,
        });
        let sky_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark sky"),
            source: wgpu::ShaderSource::Wgsl(spark_core::shader::skybox_source().into()),
        });

        // Per-object records live independently of the visible list addressed by first_instance.
        // The initial buffer starts at 64 KiB, but never larger than one whole-buffer binding can address (the bind
        // group below binds the entire buffer) and never smaller than one record.
        let instance_binding_limit = storage_limit(&granted_limits);
        let object_capacity = crate::resources::initial_object_capacity(instance_binding_limit);
        let object_buffer = object_storage(&device, "spark objects", object_capacity);
        let object_visible_buffer =
            object_storage(&device, "spark visible instances", crate::resources::visible_list_bytes(object_capacity));
        let object_bind_group = object_bind_group(&device, &object_layout, &object_buffer, &object_visible_buffer);
        let gpu_cull = crate::gpu_cull::GpuCull::new(&device, gpu_profile);

        let shadow_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark shadow shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/shadow.wgsl").into()),
        });
        // Depth-only pipeline shared by the sun map and the light cubes (they differ in the view binding).
        let depth_only = |label: &str, layout: &wgpu::PipelineLayout, masked: bool| {
            let coverage = [VERTEX_ATTRIBUTES[0], VERTEX_ATTRIBUTES[2], VERTEX_ATTRIBUTES[4]];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shadow_shader,
                    entry_point: Some(if masked { "vs_mask" } else { "vs_main" }),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: if masked { &coverage } else { &VERTEX_ATTRIBUTES[..1] },
                    })],
                },
                primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: SHADOW_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.5, clamp: 0.0 },
                }),
                multisample: Default::default(),
                fragment: masked.then_some(wgpu::FragmentState {
                    module: &shadow_shader,
                    entry_point: Some("fs_mask"),
                    compilation_options: Default::default(),
                    targets: &[],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // Light cubes: every face's view-projection lives in one buffer, picked with a dynamic offset.
        // Dynamic-offset alignment of the uniform view buffers, independent of the instance record size.
        let view_align = device.limits().min_uniform_buffer_offset_alignment as u64;
        let light_shadow_layout =
            bind_group_layout(&device, "spark light shadow", &[uniform_entry(0, true, 64, wgpu::ShaderStages::VERTEX)]);
        let light_shadow_stride = view_align.max(64);
        let light_shadow_buffer = uniform_buffer(&device, "spark light shadow views", light_shadow_stride * SHADOW_FACES as u64);
        let light_shadow_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark light shadow"),
            layout: &light_shadow_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &light_shadow_buffer,
                    offset: 0,
                    size: NonZeroU64::new(64),
                }),
            }],
        });
        // The cascades of the sun map, the same way.
        let shadow_buffer = uniform_buffer(&device, "spark shadow views", light_shadow_stride * MAX_CASCADES as u64);
        let shadow_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark shadow"),
            layout: &light_shadow_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &shadow_buffer,
                    offset: 0,
                    size: NonZeroU64::new(64),
                }),
            }],
        });
        let light_shadow_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark light shadow"),
            bind_group_layouts: &[Some(&light_shadow_layout), Some(&object_layout)],
            immediate_size: 0,
        });
        let light_shadow_pipeline = depth_only("spark light shadow", &light_shadow_pipeline_layout, false);
        let masked_shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark cutout shadow"),
            bind_group_layouts: &[Some(&light_shadow_layout), Some(&object_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let masked_shadow_pipeline = depth_only("spark cutout shadow", &masked_shadow_layout, true);
        let depth_resolve_layout = bind_group_layout(&device, "spark depth resolve", &[depth_entry(0, true, fs)]);
        let depth_resolve_layout_p = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark depth resolve"),
            bind_group_layouts: &[Some(&depth_resolve_layout)],
            immediate_size: 0,
        });
        let depth_resolve_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark depth resolve"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/depth_resolve.wgsl").into()),
        });

        let sampler = |filter: wgpu::FilterMode, address: wgpu::AddressMode| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("spark sampler"),
                address_mode_u: address,
                address_mode_v: address,
                address_mode_w: address,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            })
        };
        use wgpu::{AddressMode, FilterMode};
        let texture_samplers = [
            sampler(FilterMode::Nearest, AddressMode::Repeat),
            sampler(FilterMode::Linear, AddressMode::Repeat),
            sampler(FilterMode::Nearest, AddressMode::ClampToEdge),
            sampler(FilterMode::Linear, AddressMode::ClampToEdge),
        ];

        let mesh_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark mesh"),
            bind_group_layouts: &[Some(&frame_layout), Some(&object_layout), Some(&texture_layout), Some(&shader_layout)],
            immediate_size: 0,
        });
        let post_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark post"),
            bind_group_layouts: &[Some(&post_layout), Some(&shader_layout)],
            immediate_size: 0,
        });
        // (128, 128, 255) = +Z in tangent space; read back as data by `surface_normal`.
        let flat_normal = device
            .create_texture_with_data(
                &queue,
                &wgpu::TextureDescriptor {
                    label: Some("spark flat normal"),
                    size: extent((1, 1)),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: DATA_FORMAT,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &[128, 128, 255, 255],
            )
            .create_view(&Default::default());
        // (255, 255, 255): no occlusion, roughness / metallic factors unchanged.
        let flat_orm = device
            .create_texture_with_data(
                &queue,
                &wgpu::TextureDescriptor {
                    label: Some("spark flat orm"),
                    size: extent((1, 1)),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: DATA_FORMAT,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &[255, 255, 255, 255],
            )
            .create_view(&Default::default());
        let flat_normal = crate::resources::FlatMaps { normal: flat_normal, white: flat_orm.clone(), orm: flat_orm };
        let white = upload_texture(
            &device,
            &queue,
            &texture_layout,
            &texture_samplers,
            &flat_normal,
            &ImageData::solid(Color::WHITE),
            COLOR_FORMAT,
            None,
        );

        let builtin = |name: &str, code: &str| {
            // built-in shaders are known-good at compile time.
            let data = ShaderData::compile(name, code).expect("built-in shader compiles");
            gpu_shader(&device, &shader_layout, &texture_samplers, &white, &[], &data)
        };
        let default_surface = builtin("spark default surface", include_str!("sheen_uvs.wgsl"));
        let copy_post = builtin("spark upscale", COPY_POST);

        // Compile all built-in post-processing effect shaders.
        let mut built_in_post = Vec::with_capacity(spark_core::shader::PostFxKind::COUNT);
        let mut built_in_post_data = Vec::with_capacity(spark_core::shader::PostFxKind::COUNT);
        for kind in spark_core::shader::PostFxKind::ALL {
            let name = kind.name();
            let code = kind.shader_source();
            // Validated by spark-core's `builtin_post_effects_compile` test.
            let data = ShaderData::compile(name, code).unwrap_or_else(|e| panic!("built-in post shader '{name}': {e}"));
            let gpu = gpu_shader(&device, &shader_layout, &texture_samplers, &white, &[], &data);
            built_in_post.push(gpu);
            built_in_post_data.push(data);
        }

        // The canvas uniform holds the transform, the ambient color, the counts and every 2D light of the frame.
        let canvas_layout = bind_group_layout(
            &device,
            "spark canvas",
            &[
                uniform_entry(0, false, CANVAS_UNIFORM_SIZE, wgpu::ShaderStages::VERTEX_FRAGMENT),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        );
        let canvas_buffer = uniform_buffer(&device, "spark canvas", CANVAS_UNIFORM_SIZE);
        let canvas_occluders = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spark canvas occluders"),
            size: CANVAS_OCCLUDER_BYTES,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let canvas_shadow = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark canvas shadows"),
            size: wgpu::Extent3d { width: CANVAS_SHADOW_ANGULAR, height: CANVAS_SHADOW_LIGHTS, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let canvas_shadow_view = canvas_shadow.create_view(&Default::default());
        let canvas_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark canvas"),
            layout: &canvas_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: canvas_buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&canvas_shadow_view) },
            ],
        });
        let canvas_shadow_layout = bind_group_layout(
            &device,
            "spark canvas shadows",
            &[
                uniform_entry(0, false, CANVAS_UNIFORM_SIZE, wgpu::ShaderStages::COMPUTE),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::R32Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        );
        let canvas_shadow_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark canvas shadows"),
            layout: &canvas_shadow_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: canvas_buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: canvas_occluders.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&canvas_shadow_view) },
            ],
        });
        let canvas_shadow_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark canvas shadows"),
            bind_group_layouts: &[Some(&canvas_shadow_layout)],
            immediate_size: 0,
        });
        let canvas_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark canvas"),
            bind_group_layouts: &[Some(&canvas_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let canvas_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark canvas shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/canvas.wgsl").into()),
        });
        let canvas_shadow_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("spark canvas shadows"),
            layout: Some(&canvas_shadow_pipeline_layout),
            module: &canvas_shader,
            entry_point: Some("cs_shadow"),
            compilation_options: Default::default(),
            cache: None,
        });
        let mut canvas_pipelines = HashMap::new();
        for f in [COLOR_FORMAT, scene_format] {
            canvas_pipelines.entry(f).or_insert_with(|| canvas_pipeline(&device, &canvas_pipeline_layout, &canvas_shader, f));
        }
        let canvas_vertices = vertex_buffer(&device, 64 * 1024);
        let pass_clock = crate::pass_graph::PassClock::new(&device, &queue);

        Ok(Self {
            instance: instance.clone(),
            device,
            queue,
            info,
            gpu_profile,
            surface: None,
            surface_factory: None,
            width: width.max(1),
            height: height.max(1),
            frame_buffer,
            lights_buffer,
            clusters_buffer,
            frame_bind_group: scene_bind_group,
            object_layout,
            object_buffer,
            object_visible_buffer,
            object_bind_group,
            instance_binding_limit,
            frame_layout,
            adapter_formats,
            shadow_sampler,
            shadow_dummy,
            shadow: None,
            sky_sampler,
            sky_dummy,
            ibl,
            ssr,
            decals,
            ssgi,
            transmission,
            gi_probes,
            probes,
            probe_frame_buffer,
            probe_frame_bind_group,
            mip_gen,
            skinning: None,
            particle_compute: None,
            cubemaps: Vec::new(),
            frame_group_key: (None, None, None, 0, 0, 0),
            light_shadow_dummy,
            light_shadow: None,
            light_slots: [None; MAX_SHADOWED],
            light_shadow_cursor: 0,
            light_shadow_buffer,
            light_shadow_stride,
            light_shadow_bind_group,
            light_shadow_pipeline,
            masked_shadow_pipeline,
            light_batches: Vec::new(),
            light_batch_owner: Vec::new(),
            light_batch_faces: Vec::new(),
            sky_pipeline_layout,
            sky_shader,
            sky_pipelines: HashMap::new(),
            shadow_buffer,
            shadow_bind_group,
            depth_resolve_layout,
            depth_resolve_layout_p,
            depth_resolve_shader,
            depth_resolve_pipelines: HashMap::new(),
            texture_layout,
            texture_samplers,
            shader_layout,
            mesh_pipeline_layout,
            post_layout,
            post_pipeline_layout,
            default_surface,
            copy_post,
            built_in_post,
            built_in_post_data,
            shaders: Vec::new(),
            post_targets: Vec::new(),
            pass_buffers: Vec::new(),
            taa_output_size: None,
            taa: None,
            canvas_buffer,
            canvas_occluders,
            canvas_bind_group,
            canvas_pipeline_layout,
            canvas_shader,
            canvas_pipelines,
            canvas_shadow_pipeline,
            canvas_shadow_bind_group,
            canvas_vertices,
            canvas_ui_base: 0,
            glyphs: None,
            glyph_version: 0,
            scene_target: None,
            capture: None,
            occlusion: crate::occlusion::Occlusion::default(),
            exposure: crate::exposure::Exposure::probe(adapter),
            gpu_cull,
            meshlets: Default::default(),
            meshes: Vec::new(),
            wire_edges: HashMap::new(),
            mesh_uids: Vec::new(),
            texture_uids: Vec::new(),
            cubemap_uids: Vec::new(),
            uploads: 0,
            frame_group_stale: false,
            textures: Vec::new(),
            white,
            flat_normal,
            normal_mapped_groups: HashMap::new(),
            sheen_groups: HashMap::new(),
            data_textures: HashMap::new(),
            asset_binding_key: (u64::MAX, u64::MAX),
            mesh_edits: 0,
            texture_edits: 0,
            candidates: Vec::new(),
            order: Vec::new(),
            batches: Vec::new(),
            shadow_batches: Vec::new(),
            cascade_batches: Vec::new(),
            object_slots: Default::default(),
            object_mirror: Vec::new(),
            index_mirror: Vec::new(),
            compacted_bytes: 0,
            world_matrices: Vec::new(),
            world_visible: Vec::new(),
            device_lost,
            scene_format,
            camera_history: None,
            prev_view_proj: Mat4::IDENTITY,
            history_view_proj: Mat4::IDENTITY,
            seen_level: (0, 0),
            last_camera: None,
            last_stats: FrameStats::default(),
            graph: crate::pass_graph::FrameGraph::new(),
            executed: Vec::new(),
            disabled_passes: Vec::new(),
            copies_after: Vec::new(),
            pass_clock,
            pass_timing: std::env::var_os("SPARK_PASS_TIMINGS").is_some(),
            last_pass_ms: Vec::new(),
            last_pass_names: Vec::new(),
            presented: false,
        })
    }
}

/// Installs the error and device-lost callbacks of a device and returns the flag they set. Once per device: a second
/// call would replace the first one's callbacks.
pub(crate) fn watch_device(device: &wgpu::Device) -> Arc<AtomicBool> {
    // GPU error handling: log uncaptured errors instead of panicking.
    device.on_uncaptured_error(Arc::new(|e| match e {
        wgpu::Error::Validation { description, .. } => log::error!("GPU validation error: {description}"),
        wgpu::Error::OutOfMemory { source, .. } => log::error!("GPU out of memory: {source}"),
        wgpu::Error::Internal { description, .. } => log::error!("GPU internal error: {description}"),
    }));
    let device_lost = Arc::new(AtomicBool::new(false));
    device.set_device_lost_callback({
        // The shared-device registry owns a device clone. Its callback must not keep the registry's weak flag alive.
        let flag = Arc::downgrade(&device_lost);
        Box::new(move |reason, msg| {
            if let Some(flag) = flag.upgrade() {
                log::error!("GPU device lost: {reason:?}: {msg}");
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        })
    });
    device_lost
}

pub(crate) async fn request_adapter_async(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<wgpu::Adapter, String> {
    let mut tried: Vec<&str> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for (pref, fallback, label) in [
        (wgpu::PowerPreference::HighPerformance, false, "HighPerformance"),
        (wgpu::PowerPreference::LowPower, false, "LowPower"),
        (wgpu::PowerPreference::None, true, "force_fallback_adapter"),
    ] {
        tried.push(label);
        match instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: pref,
                force_fallback_adapter: fallback,
                compatible_surface: surface,
                ..Default::default()
            })
            .await
        {
            Ok(adapter) => {
                let info = adapter.get_info();
                log::info!("GPU adapter selected via {label}: {} ({:?})", info.name, info.backend);
                return Ok(adapter);
            }
            Err(e) => {
                log::warn!("request_adapter {label} failed: {e}");
                errors.push(format!("{label}: {e}"));
            }
        }
    }

    let available: Vec<String> = instance
        .enumerate_adapters(wgpu::Backends::all())
        .await
        .iter()
        .map(|a| {
            let info = a.get_info();
            format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type)
        })
        .collect();

    Err(format!(
        "no compatible GPU found.\n\
         Tried: {}\n\
         Errors: {}\n\
         Available GPUs: {}\n\
         Hint: clear WGPU_BACKEND, update the graphics driver and run `spark doctor`. Use Vulkan on Linux, DirectX 12 or Vulkan on Windows.",
        tried.join(", "),
        errors.join("; "),
        if available.is_empty() { "none".into() } else { available.join(", ") },
    ))
}

/// Opens a device with the profile its adapter calls for (see [`crate::limits::select`]): the full desktop profile on
/// a native GPU, the limited (WebGL2-baseline) profile on a GL adapter or one below that baseline. Features are
/// intersected with the adapter's and every limit is clamped to it, so the device is never asked for more than the
/// adapter reports. The granted limits are then checked with [`check_device`], so a device that cannot run the
/// storage-based 3D pass is refused here instead of at its first frame.
pub(crate) async fn request_device_async(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue), String> {
    let caps = AdapterCaps::of(adapter);
    let request = limits::select(&caps);
    limits::log_request(&request);
    let desc = wgpu::DeviceDescriptor {
        label: Some("spark"),
        required_features: request.features,
        required_limits: request.limits,
        memory_hints: wgpu::MemoryHints::Performance,
        ..Default::default()
    };
    let (device, queue) = adapter.request_device(&desc).await.map_err(|e| format!("cannot open GPU device: {e}"))?;
    // Check the limits the device actually granted, not the ones that were requested.
    check_device(caps.backend, &device.limits())?;
    Ok((device, queue))
}

/// Blocking [`request_adapter_async`] for desktop callers.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn request_adapter(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<wgpu::Adapter, String> {
    pollster::block_on(request_adapter_async(instance, surface))
}

/// Blocking [`request_device_async`] for desktop callers.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn request_device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue), String> {
    pollster::block_on(request_device_async(adapter))
}

/// The device cannot grant the storage buffers or sampled textures the 3D pass needs.
/// Registered as `SPK-1501` in `spark-api/src/codes.rs`.
pub(crate) const SPK_DEVICE_REFUSED: &str = "SPK-1501";

/// Minimum storage bindings per stage: object records and lights in both stages, plus draw indices in
/// the vertex stage or the clustered light grid in the fragment stage (see [`crate::clusters`]).
pub(crate) const STORAGE_BUFFERS: u32 = 3;
/// Sampled textures the lit surface shader binds in its fragment stage: 13 frame textures in group 0 (sky cube, sun
/// shadow, light shadows, three IBL maps, the SSR color and depth, decals, SSGI, the glass copy, the GI probes and the
/// reflection probe cubes), the 4 material maps in group 2 and the 2 textures of a custom shader in group 3. wgpu's
/// default limit is 16, which a host that opens its own device (the editor through eframe) gets unless it asks for the
/// adapter's limits.
pub(crate) const SAMPLED_TEXTURES: u32 = 19;

/// Bytes one storage binding must reach: the cluster block is the widest of the three and dominates both the 16 KiB
/// light list and one 256-byte instance record.
pub(crate) fn storage_requirement() -> u64 {
    LIGHTS_BUFFER_SIZE.max(crate::clusters::CLUSTER_BUFFER_SIZE).max(size_of::<ObjectUniform>() as u64)
}

fn storage_limit(limits: &wgpu::Limits) -> u64 {
    limits.max_storage_buffer_binding_size.min(limits.max_buffer_size)
}

/// The pinned wgpu GL backend has a 16-slot texture map. Asking a host to reopen that
/// device with higher limits cannot fix it. Apply the same check to shared and owned devices.
fn check_device(backend: wgpu::Backend, limits: &wgpu::Limits) -> Result<(), String> {
    let textures = limits.max_sampled_textures_per_shader_stage;
    if backend == wgpu::Backend::Gl && textures < SAMPLED_TEXTURES {
        return Err(format!(
            "{SPK_DEVICE_REFUSED}: the OpenGL device grants {textures} sampled textures per shader stage; \
             Spark's lit surface requires {SAMPLED_TEXTURES}.\n  \
             fix: clear WGPU_BACKEND and run `spark doctor`. Use Vulkan on Linux, DirectX 12 or Vulkan on Windows."
        ));
    }
    check_storage(limits)
}

/// The scene needs three storage bindings per stage and a binding size large enough for the cluster block.
/// Its draw list is consumed by the vertex shader, so no fourth fragment-stage binding is required.
///
/// Spark 1.0 targets desktop GPUs and has no web / WebGL2 target, so a device below this (the WebGL2 baseline grants
/// 0 storage buffers) is refused with [`SPK_DEVICE_REFUSED`] and an actionable message instead of panicking in a
/// constructor or failing pipeline validation on the first frame.
pub(crate) fn check_storage(limits: &wgpu::Limits) -> Result<(), String> {
    let buffers = limits.max_storage_buffers_per_shader_stage;
    let binding = storage_limit(limits);
    let required = storage_requirement();
    if buffers < STORAGE_BUFFERS || binding < required {
        return Err(format!(
            "{SPK_DEVICE_REFUSED}: this GPU cannot run Spark. Spark 1.0 targets desktop GPUs and has no WebGL2 or web \
             fallback: the 3D pass binds three storage buffers (the scene instance records, the light list and the \
             clustered light grid), which this device does not grant.\n  \
             granted:  {buffers} storage buffer(s) per shader stage, {binding} bytes per storage binding\n  \
             required: {STORAGE_BUFFERS} storage buffers per shader stage, at least {required} bytes per storage binding\n  \
             fix: update the GPU driver, use a desktop GPU (Windows with DirectX 12 or Vulkan), or run `spark doctor` \
             to see what this machine offers."
        ));
    }
    let textures = limits.max_sampled_textures_per_shader_stage;
    if textures < SAMPLED_TEXTURES {
        return Err(format!(
            "{SPK_DEVICE_REFUSED}: this GPU device cannot run Spark's lit surface shader: it binds {SAMPLED_TEXTURES} \
             sampled textures per shader stage, and the device was opened with a limit of {textures}.\n  \
             fix: a program that opens its own wgpu device must request the adapter's limits \
             (`required_limits: adapter.limits()`); wgpu's default is 16. Otherwise update the GPU driver or run \
             `spark doctor`."
        ));
    }
    Ok(())
}

/// Backends chosen by a `WGPU_BACKEND` value: `None` (unset or blank) means "all backends";
/// otherwise the comma list (`dx12`, `vulkan,gl`, ...). Pure, so it needs no environment access.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn backends_from_value(value: Option<&std::ffi::OsStr>) -> wgpu::Backends {
    match value.map(|v| v.to_string_lossy()) {
        Some(v) if !v.trim().is_empty() => wgpu::Backends::from_comma_list(&v),
        _ => wgpu::Backends::default(),
    }
}

/// Applies the `WGPU_BACKEND` env var to `desc` (read once, never modified). wgpu itself would treat a
/// blank value as "no backend at all", so a blank value is handled here as "unset".
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn with_backend_env(mut desc: wgpu::InstanceDescriptor) -> wgpu::InstanceDescriptor {
    desc.backends = backends_from_value(std::env::var_os("WGPU_BACKEND").as_deref());
    desc
}

#[cfg(test)]
mod backend_tests {
    use super::*;
    use crate::clusters::CLUSTER_BUFFER_SIZE;
    use crate::uniforms::LIGHTS_BUFFER_SIZE;
    use std::ffi::OsStr;

    #[test]
    fn unset_or_blank_means_all_backends() {
        assert_eq!(backends_from_value(None), wgpu::Backends::all());
        assert_eq!(backends_from_value(Some(OsStr::new(""))), wgpu::Backends::all());
        assert_eq!(backends_from_value(Some(OsStr::new("  \t"))), wgpu::Backends::all());
    }

    #[test]
    fn names_are_parsed() {
        assert_eq!(backends_from_value(Some(OsStr::new("dx12"))), wgpu::Backends::DX12);
        assert_eq!(backends_from_value(Some(OsStr::new(" GL , vk "))), wgpu::Backends::GL | wgpu::Backends::VULKAN);
        assert_eq!(backends_from_value(Some(OsStr::new("d3d12,vulkan"))), wgpu::Backends::DX12 | wgpu::Backends::VULKAN);
    }

    #[test]
    fn gl_texture_limit_points_to_a_usable_backend_not_a_larger_device_request() {
        let limits = wgpu::Limits::default();
        let refusal = check_device(wgpu::Backend::Gl, &limits).unwrap_err();
        assert!(refusal.starts_with(SPK_DEVICE_REFUSED) && refusal.contains("OpenGL") && refusal.contains("16") && refusal.contains("19"));
        assert!(refusal.contains("clear WGPU_BACKEND") && refusal.contains("spark doctor") && refusal.contains("Vulkan"));
        assert!(!refusal.contains("adapter.limits()"));
        let shared = check_device(wgpu::Backend::Vulkan, &limits).unwrap_err();
        assert!(shared.contains("adapter.limits()"), "a host can still request higher limits on a suitable native adapter");
        let enough = wgpu::Limits { max_sampled_textures_per_shader_stage: SAMPLED_TEXTURES, ..limits };
        assert!(check_device(wgpu::Backend::Vulkan, &enough).is_ok());
    }

    #[test]
    fn unknown_names_select_nothing() {
        // same as wgpu's own behavior: the error then surfaces as "no compatible GPU"
        assert!(backends_from_value(Some(OsStr::new("bogus"))).is_empty());
    }

    /// Exactly three storage buffers (group 1 instance records, group 0 binding 6 lights, group 0 binding 10 the
    /// cluster block) and a binding that fits the widest of the three: the cluster block dominates the 16 KiB light
    /// list. The WebGL2 baseline grants 0 storage buffers; Spark 1.0 has no web target, so that device is refused with
    /// SPK-1501 and the numbers, never drawn with a fallback path.
    #[test]
    fn storage_requirement_needs_three_buffers_and_the_cluster_block() {
        let required = storage_requirement();
        assert_eq!(required, CLUSTER_BUFFER_SIZE, "the cluster block is the bigger binding");
        assert_eq!(std::mem::size_of::<ObjectUniform>(), 304);
        const { assert!(CLUSTER_BUFFER_SIZE > LIGHTS_BUFFER_SIZE, "the cluster block dominates the light list") };
        assert_eq!(STORAGE_BUFFERS, 3, "the gate promises three storage buffers");

        // The WebGL2 baseline is the concrete unsupported device: 0 storage buffers and a 0-byte storage binding.
        let webgl2 = wgpu::Limits::downlevel_webgl2_defaults();
        assert_eq!(webgl2.max_storage_buffers_per_shader_stage, 0);
        let refused = check_storage(&webgl2).expect_err("the WebGL2 baseline cannot bind a storage buffer");
        assert!(refused.starts_with(SPK_DEVICE_REFUSED), "{refused}");
        assert!(refused.starts_with("SPK-1501"), "{refused}");
        assert!(refused.contains("Spark 1.0 targets desktop GPUs"), "{refused}");
        assert!(refused.contains("three storage buffers"), "{refused}");
        assert!(refused.contains(&format!("at least {required} bytes")), "{refused}");
        assert!(refused.contains("spark doctor"), "{refused}");

        // Exact boundary: 3 buffers and "required" bytes pass; one buffer fewer or one byte short fails.
        let enough_textures = wgpu::Limits { max_sampled_textures_per_shader_stage: SAMPLED_TEXTURES, ..webgl2.clone() };
        for (buffers, binding, ok) in [(2, required, false), (3, required - 1, false), (3, required, true)] {
            let limits = wgpu::Limits {
                max_storage_buffers_per_shader_stage: buffers,
                max_storage_buffer_binding_size: binding,
                ..enough_textures.clone()
            };
            assert_eq!(check_storage(&limits).is_ok(), ok, "buffers={buffers}, binding={binding}");
        }

        // The sampled-texture boundary: wgpu's default of 16 (what eframe opens) and one short are refused with the fix.
        assert_eq!(SAMPLED_TEXTURES, 19, "13 frame + 4 material + 2 custom-shader textures");
        let storage_ok =
            wgpu::Limits { max_storage_buffers_per_shader_stage: 3, max_storage_buffer_binding_size: required, ..webgl2.clone() };
        let too_small =
            wgpu::Limits { max_sampled_textures_per_shader_stage: SAMPLED_TEXTURES, max_buffer_size: required - 1, ..storage_ok.clone() };
        assert!(check_storage(&too_small).is_err(), "a binding cannot exceed the largest allocatable buffer");
        for (textures, ok) in [(16, false), (SAMPLED_TEXTURES - 1, false), (SAMPLED_TEXTURES, true)] {
            let limits = wgpu::Limits { max_sampled_textures_per_shader_stage: textures, ..storage_ok.clone() };
            let checked = check_storage(&limits);
            assert_eq!(checked.is_ok(), ok, "textures={textures}");
            if let Err(refused) = checked {
                assert!(refused.starts_with("SPK-1501") && refused.contains("adapter.limits()"), "{refused}");
            }
        }

        // The message states what was granted next to what is required.
        let limits = wgpu::Limits { max_storage_buffers_per_shader_stage: 2, max_storage_buffer_binding_size: required, ..webgl2.clone() };
        let refused = check_storage(&limits).expect_err("two storage buffers are not enough");
        assert!(refused.contains("granted:  2 storage buffer(s)"), "{refused}");
        assert!(refused.contains(&format!("{required} bytes per storage binding")), "{refused}");
    }
}

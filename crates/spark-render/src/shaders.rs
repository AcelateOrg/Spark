//! Game and built-in shaders on the GPU: modules, pipelines, parameters.

use std::collections::HashMap;

use spark_core::shader::MAX_PARAMS_SIZE;
use spark_core::{Assets, ShaderData, ShaderKind, TextureId, Vertex};

use crate::consts::*;
use crate::gpu_util::*;
use crate::renderer::*;
use crate::resources::*;

impl Renderer {
    /// GPU copies of the game's shaders: (re)built when added / hot-reloaded, params uploaded every frame.
    pub(crate) fn sync_shaders(&mut self, assets: &Assets) {
        for i in 0..assets.shader_count() {
            // loop bound is assets.shader_count(), so id is in range.
            let Some(data) = assets.shader(spark_core::ShaderId(i as u32)) else { continue };
            if self.shaders.get(i).is_none_or(|s| s.version != data.version) {
                let g =
                    gpu_shader(&self.device, &self.shader_layout, &self.texture_samplers, &self.white, &self.textures, &self.compute, data);
                if i < self.shaders.len() {
                    self.shaders[i] = g;
                } else {
                    self.shaders.push(g);
                }
            } else if self.shaders[i].textures != data.textures || self.shaders[i].buffers != data.buffers {
                let s = &mut self.shaders[i];
                s.resources = shader_resources(
                    &self.device,
                    &self.shader_layout,
                    &self.texture_samplers,
                    (&self.white, &self.textures),
                    &s.params,
                    data.textures,
                    self.compute.drawn(data.buffers),
                );
                s.textures = data.textures;
                s.buffers = data.buffers;
            }
            self.queue.write_buffer(&self.shaders[i].params, 0, &data.values);
        }
        self.warm_shaders();
    }

    /// Builds the pipelines of shaders that were loaded but not drawn yet, in the variants the game already draws with.
    /// The driver takes tens of milliseconds for one: better while a level loads than when its first explosion appears.
    fn warm_shaders(&mut self) {
        const MOST: usize = 8;
        for kind in [ShaderKind::Surface, ShaderKind::Post] {
            if !self.shaders.iter().any(|s| s.kind == kind && s.module.is_some() && s.pipelines.is_empty()) {
                continue;
            }
            let base = if kind == ShaderKind::Surface { &self.default_surface } else { &self.copy_post };
            let mut keys: Vec<PipelineKey> = Vec::new();
            for shader in std::iter::once(base).chain(self.shaders.iter().filter(|s| s.kind == kind)) {
                for (key, pipeline) in &shader.pipelines {
                    // The debug views are looked at on purpose: no game waits for them.
                    let debug = key.1 & (VARIANT_WIREFRAME | VARIANT_OVERDRAW) != 0;
                    if pipeline.is_some() && !debug && !keys.contains(key) {
                        keys.push(*key);
                    }
                }
            }
            // Plain variants first: the numbers grow with the rarer features.
            keys.sort_unstable_by_key(|key| (key.1, key.2));
            keys.truncate(MOST);
            if keys.is_empty() {
                continue; // nothing was drawn yet: the next frame knows the format
            }
            let plain = if kind == ShaderKind::Surface { &self.mesh_pipeline_layout } else { &self.post_pipeline_layout };
            let (layers, tracer, clusters) = (&self.layers, &self.tracer, &self.virtual_layouts);
            let device = &self.device;
            let warm = |_, shaders: &mut [GpuShader]| {
                for shader in shaders.iter_mut().filter(|s| s.kind == kind && s.module.is_some() && s.pipelines.is_empty()) {
                    for key in &keys {
                        let layout = match kind {
                            ShaderKind::Surface => surface_layout(plain, layers, tracer, clusters, key.1),
                            _ => plain,
                        };
                        ensure_pipeline(device, layout, shader, *key);
                    }
                }
            };
            #[cfg(not(target_arch = "wasm32"))]
            spark_core::tasks::for_each_chunk(&mut self.shaders, 1, warm);
            // The objects of WebGPU belong to one thread; the browser compiles beside it by itself.
            #[cfg(target_arch = "wasm32")]
            warm(0, &mut self.shaders);
        }
    }

    /// Uploads the parameters of the enabled built-in effects. A name mismatch is an engine bug
    /// (covered by tests); it is logged instead of panicking a running game.
    pub(crate) fn update_postfx_params(&mut self, passes: &[(spark_core::shader::PostFxKind, spark_core::render::PostFxParams)]) {
        for (kind, params) in passes {
            let i = *kind as usize;
            let data = &mut self.built_in_post_data[i];
            for (name, value) in params {
                if let Err(e) = data.set_param(name, value) {
                    log::error!("{e}");
                }
            }
            self.queue.write_buffer(&self.built_in_post[i].params, 0, &data.values);
        }
    }

    pub(crate) fn shader(&self, r: ShaderRef) -> &GpuShader {
        match r {
            ShaderRef::Default => &self.default_surface,
            ShaderRef::Copy => &self.copy_post,
            ShaderRef::Asset(i) => &self.shaders[i],
            ShaderRef::Fx(k) => &self.built_in_post[k as usize],
        }
    }

    /// Asset shader `id` if it exists and is of `kind`.
    pub(crate) fn asset_shader(&self, id: Option<spark_core::ShaderId>, kind: ShaderKind) -> Option<ShaderRef> {
        asset_shader(&self.shaders, id, kind)
    }

    /// Builds the pipeline of `r` for `format` if needed. `false` = the shader cannot be used.
    pub(crate) fn ensure_shader_pipeline(&mut self, r: ShaderRef, key: PipelineKey) -> bool {
        let s = match r {
            ShaderRef::Default => &mut self.default_surface,
            ShaderRef::Copy => &mut self.copy_post,
            ShaderRef::Asset(i) => &mut self.shaders[i],
            ShaderRef::Fx(k) => &mut self.built_in_post[k as usize],
        };
        let layout = match s.kind {
            ShaderKind::Surface => surface_layout(&self.mesh_pipeline_layout, &self.layers, &self.tracer, &self.virtual_layouts, key.1),
            ShaderKind::Post => &self.post_pipeline_layout,
            ShaderKind::Compute => return false,
        };
        ensure_pipeline(&self.device, layout, s, key);
        s.pipelines.get(&key).is_some_and(|p| p.is_some())
    }

    pub(crate) fn try_pipeline(&self, r: ShaderRef, key: PipelineKey) -> Option<&wgpu::RenderPipeline> {
        self.shader(r).pipelines.get(&key).and_then(|p| p.as_ref())
    }

    /// Broken game shaders may fall back to the built-in surface. A broken default cannot:
    /// submitting even one invalid pipeline rejects the whole command buffer, including the HUD.
    pub(crate) fn surface_pipeline(&mut self, shader: ShaderRef, key: PipelineKey) -> Result<ShaderRef, String> {
        if self.ensure_shader_pipeline(shader, key) {
            return Ok(shader);
        }
        if shader != ShaderRef::Default && self.ensure_shader_pipeline(ShaderRef::Default, key) {
            return Ok(ShaderRef::Default);
        }
        let detail = self
            .default_surface
            .errors
            .iter()
            .find(|(k, _)| k.is_none_or(|k| k == key))
            .map_or("pipeline unavailable", |(_, message)| message.as_str());
        let (format, variant, samples) = key;
        Err(format!("{}: cannot render the default surface ({format:?}, variant {variant}, {samples}x): {detail}", self.info.backend))
    }
}

/// The frame group of some variants has more in it, and clusters have an object group of their own.
fn surface_layout<'a>(
    plain: &'a wgpu::PipelineLayout,
    layers: &'a Option<crate::layers::Layers>,
    tracer: &'a Option<crate::raytrace::Tracer>,
    clusters: &'a Option<crate::virtual_geometry::Layouts>,
    variant: u16,
) -> &'a wgpu::PipelineLayout {
    let has = |bit: u16| variant & bit != 0;
    match (layers, clusters, tracer) {
        (Some(layers), _, _) if has(VARIANT_LAYERED) => &layers.mesh_layout,
        (_, Some(clusters), _) if has(VARIANT_VIRTUAL) => clusters.surface(has(VARIANT_TRACED)),
        (_, _, Some(tracer)) if has(VARIANT_TRACED) => &tracer.mesh_layout,
        _ => plain,
    }
}

/// Uploads a shader to the GPU (its module is validated by the GPU here; a rejected shader logs an error).
pub(crate) fn gpu_shader(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    samplers: &[wgpu::Sampler; 4],
    white: &GpuTexture,
    textures: &[GpuTexture],
    compute: &crate::compute::Compute,
    data: &ShaderData,
) -> GpuShader {
    let scope = crate::gpu_util::validation_scope(device);
    let mut source = std::borrow::Cow::from(data.source.as_str());
    if data.kind == ShaderKind::Surface && crate::layers::supported(&device.limits()) {
        source.to_mut().push_str(crate::layers::SURFACE);
    }
    if data.kind == ShaderKind::Surface && crate::raytrace::supported(device.features(), &device.limits()) {
        source.to_mut().push_str(crate::raytrace::SURFACE);
    }
    let own_depth = data.source.contains("fn spark_fs_raster(");
    if data.kind == ShaderKind::Surface && crate::virtual_geometry::supported(&device.limits()) {
        source.to_mut().push_str(crate::virtual_geometry::SURFACE);
    }
    let moves = data.kind == ShaderKind::Surface && source.contains("= vertex(spark_turned(");
    let module = crate::gpu_util::wgsl(device, &data.name, source);
    let mut errors = Vec::new();
    let module = match crate::gpu_util::scope_error(scope) {
        None => Some(module),
        Some(e) => {
            log::error!("shader {}: the GPU rejected the module: {e}", data.name);
            errors.push((None, e.to_string()));
            None
        }
    };
    let params = uniform_buffer(device, "spark shader params", data.values.len().clamp(16, MAX_PARAMS_SIZE) as u64);
    let resources = shader_resources(device, layout, samplers, (white, textures), &params, data.textures, compute.drawn(data.buffers));
    GpuShader {
        name: data.name.clone(),
        kind: data.kind,
        version: data.version,
        own_depth,
        module,
        pipelines: HashMap::new(),
        errors,
        params,
        resources,
        textures: data.textures,
        buffers: data.buffers,
        moves,
    }
}

/// `white` stands in for a texture that is not among the loaded ones.
pub(crate) fn shader_resources(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    samplers: &[wgpu::Sampler; 4],
    (white, textures): (&GpuTexture, &[GpuTexture]),
    params: &wgpu::Buffer,
    bound: [Option<TextureId>; 2],
    data: [&wgpu::Buffer; 2],
) -> wgpu::BindGroup {
    let view = |t: Option<TextureId>| t.and_then(|t| textures.get(t.0 as usize)).map(|g| &g.view).unwrap_or(&white.view);
    shader_resource_views(device, layout, samplers, params, bound.map(view), data)
}

pub(crate) fn shader_resource_views(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    samplers: &[wgpu::Sampler; 4],
    params: &wgpu::Buffer,
    views: [&wgpu::TextureView; 2],
    data: [&wgpu::Buffer; 2],
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("spark shader resources"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(views[0]) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(views[1]) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&samplers[1]) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&samplers[0]) },
            wgpu::BindGroupEntry { binding: 5, resource: data[0].as_entire_binding() },
            wgpu::BindGroupEntry { binding: 6, resource: data[1].as_entire_binding() },
        ],
    })
}

/// Pipeline of a shader for one output format (cached; `None` cached when the GPU rejects it).
pub(crate) fn ensure_pipeline(device: &wgpu::Device, layout: &wgpu::PipelineLayout, s: &mut GpuShader, key: PipelineKey) {
    if s.pipelines.contains_key(&key) {
        return;
    }
    let (format, variant, samples) = key;
    let Some(module) = &s.module else {
        s.pipelines.insert(key, None);
        return;
    };
    let wire = variant & VARIANT_WIREFRAME != 0;
    let overdraw = variant & VARIANT_OVERDRAW != 0;
    let diagnostic = wire || overdraw;
    let transparent = variant & (VARIANT_ALPHA | VARIANT_ADDITIVE) != 0;
    let blend = if wire {
        None
    } else if overdraw || variant & VARIANT_ADDITIVE != 0 {
        Some(wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        })
    } else if variant & VARIANT_ALPHA != 0 {
        Some(wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::OVER,
        })
    } else {
        None
    };
    let scope = crate::gpu_util::validation_scope(device);
    let fabric = variant & VARIANT_SHEEN_UVS != 0;
    let baked = variant & VARIANT_LIGHTMAP != 0;
    let uv2 = baked || variant & VARIANT_UV2 != 0;
    const SECOND_UVS: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![6 => Float32x2];
    const LIGHT_UVS: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![6 => Float32x4];
    let vertex_buffers = [
        Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &VERTEX_ATTRIBUTES,
        }),
        fabric.then_some(wgpu::VertexBufferLayout {
            array_stride: size_of::<[f32; 4]>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: const { &wgpu::vertex_attr_array![5 => Float32x4] },
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: if baked { size_of::<[f32; 4]>() } else { size_of::<[f32; 2]>() } as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: if baked { &LIGHT_UVS } else { &SECOND_UVS },
        }),
    ];
    let layered = variant & VARIANT_LAYERED != 0;
    let mut constants = Vec::new();
    if s.kind == ShaderKind::Surface && variant & VARIANT_UV_MAPS != 0 {
        constants.push(("SPARK_UV_MAPS", 1.0));
    }
    if layered {
        constants.push(("SPARK_SAMPLES", f64::from(samples)));
        constants.push(("SPARK_ADDS_LIGHT", f64::from(u8::from(variant & VARIANT_ADDITIVE != 0))));
    }
    let surface = s.kind == ShaderKind::Surface;
    let clusters = surface && variant & VARIANT_VIRTUAL != 0;
    // The vertices come from the clusters; what else a mesh has is read only where it is used.
    let extra = [("SPARK_VIRTUAL_UV2", f64::from(u8::from(uv2))), ("SPARK_VIRTUAL_FABRIC", f64::from(u8::from(fabric)))];
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(&s.name),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(match (fabric, uv2) {
                (false, false) if clusters => "spark_virtual_vs",
                _ if clusters => "spark_virtual_extra_vs",
                (false, false) => "spark_vs",
                (true, false) => "spark_sheen_vs",
                (false, true) if baked => "spark_light_vs",
                (true, true) if baked => "spark_sheen_light_vs",
                (false, true) => "spark_uv2_vs",
                (true, true) => "spark_sheen_uv2_vs",
            }),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: if clusters && (fabric || uv2) { &extra } else { &[] },
                ..Default::default()
            },
            buffers: if !surface || clusters {
                &[]
            } else if uv2 {
                &vertex_buffers
            } else if fabric {
                &vertex_buffers[..2]
            } else {
                &vertex_buffers[..1]
            },
        },
        primitive: if surface {
            wgpu::PrimitiveState {
                topology: if wire { wgpu::PrimitiveTopology::LineList } else { wgpu::PrimitiveTopology::TriangleList },
                front_face: if variant & VARIANT_MIRRORED != 0 { wgpu::FrontFace::Cw } else { wgpu::FrontFace::Ccw },
                cull_mode: if wire || variant & VARIANT_DOUBLE_SIDED != 0 { None } else { Some(wgpu::Face::Back) },
                ..Default::default()
            }
        } else {
            wgpu::PrimitiveState::default()
        },
        depth_stencil: surface.then(|| wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(!transparent && !diagnostic),
            depth_compare: Some(if diagnostic { wgpu::CompareFunction::Always } else { wgpu::CompareFunction::Greater }),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(if wire {
                "spark_wire_fs"
            } else if overdraw {
                "spark_overdraw_fs"
            } else if layered {
                "spark_layered_fs"
            } else if variant & VARIANT_TRACE_SURFACE != 0 {
                "spark_trace_surface_fs"
            } else if variant & VARIANT_TRACED != 0 {
                if s.own_depth { "spark_traced_fs_stable" } else { "spark_traced_fs" }
            } else {
                "spark_fs"
            }),
            compilation_options: wgpu::PipelineCompilationOptions { constants: &constants, ..Default::default() },
            targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let pipeline = match crate::gpu_util::scope_error(scope) {
        None => Some(pipeline),
        Some(e) => {
            log::error!("shader {}: cannot build its pipeline: {e}", s.name);
            s.errors.push((Some(key), e.to_string()));
            None
        }
    };
    s.pipelines.insert(key, pipeline);
}

/// See [`Renderer::asset_shader`].
pub(crate) fn asset_shader(shaders: &[GpuShader], id: Option<spark_core::ShaderId>, kind: ShaderKind) -> Option<ShaderRef> {
    let i = id?.0 as usize;
    (shaders.get(i)?.kind == kind).then_some(ShaderRef::Asset(i))
}

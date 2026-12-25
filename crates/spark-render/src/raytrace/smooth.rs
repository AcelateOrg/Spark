//! The images of the rays and the passes that take the noise out of them (`shaders/raytrace_smooth.wgsl`).

use bytemuck::{Pod, Zeroable};

use super::{DEPTH_TYPE, FORMAT, LAMPS, Wanted, fill, layout_entry, picture_type, pipeline, uniform, uniform_type};
use crate::consts::DEPTH_FORMAT;

const AGE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
/// Places of the pictures in [`Targets::signals`]; the layer a surface reads is one more, the first is the guide.
pub(super) const REFLECTION: usize = 0;
pub(super) const LIGHT: usize = 1;
/// Two of them: the sun and three lamps, four more lamps.
pub(super) const SHADOWS: usize = 2;
const SIGNALS: usize = 4;
/// Dynamic offsets of uniform buffers keep to this on every device.
const STRIDE: usize = 256;

/// Matches `struct View` in raytrace_smooth.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct ViewUniform {
    pub(super) inv_view_proj: [[f32; 4]; 4],
    pub(super) before: [[f32; 4]; 4],
    pub(super) size: [f32; 4],
    pub(super) planes: [f32; 4],
}

/// Matches `struct Job`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Job {
    info: [f32; 4],
    fresh: [f32; 4],
}

/// How a picture is smoothed.
struct Recipe {
    /// Most frames averaged.
    frames: f32,
    /// Distances of the neighbours, pass after pass.
    blurs: &'static [f32],
    /// Share of the blur a settled picture keeps.
    settled: f32,
    /// Sharper on smooth surfaces.
    glossy: bool,
}

const RECIPES: [Recipe; SIGNALS] = [
    Recipe { frames: 24.0, blurs: &[1.0, 2.0, 4.0], settled: 0.6, glossy: true },
    Recipe { frames: 48.0, blurs: &[1.0, 2.0, 4.0, 8.0], settled: 0.7, glossy: false },
    Recipe { frames: 16.0, blurs: &[1.0, 2.0], settled: 0.3, glossy: false },
    Recipe { frames: 16.0, blurs: &[1.0, 2.0], settled: 0.3, glossy: false },
];
/// One average and at most four blurs per picture.
const JOBS: usize = SIGNALS * 5;

pub(super) struct Signal {
    /// What the rays of this frame found.
    pub(super) raw: wgpu::TextureView,
    /// The average of this frame and of the last one, by turns.
    past: [wgpu::TextureView; 2],
}

pub(super) struct Targets {
    pub(super) full: (u32, u32),
    pub(super) size: (u32, u32),
    pub(super) scale: u32,
    wanted: Wanted,
    pub(super) depth: wgpu::TextureView,
    pub(super) surface: wgpu::TextureView,
    guides: [wgpu::TextureView; 2],
    ages: [wgpu::TextureView; 2],
    pub(super) signals: [Option<Signal>; SIGNALS],
    scratch: [wgpu::TextureView; 2],
    /// What surfaces read, and its layers one by one.
    pub(super) image: wgpu::TextureView,
    layers: Vec<wgpu::TextureView>,
    /// The bindings of the rays and the generation of the scene they were made for.
    pub(super) group: Option<(u64, wgpu::BindGroup)>,
    turn: usize,
    /// Pictures since the last cut.
    age: u32,
}

fn texture(device: &wgpu::Device, label: &str, size: (u32, u32), layers: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

impl Targets {
    pub(super) fn new(device: &wgpu::Device, full: (u32, u32), scale: u32, wanted: Wanted) -> Self {
        let size = (full.0.div_ceil(scale).max(1), full.1.div_ceil(scale).max(1));
        let view = |label, size, format| texture(device, label, size, 1, format).create_view(&Default::default());
        let small = |label| view(label, size, FORMAT);
        let signal = |on: bool| on.then(|| Signal { raw: small("spark rays"), past: [small("spark ray past"), small("spark ray past")] });
        let image = texture(device, "spark traced", size, SIGNALS as u32 + 1, FORMAT);
        let layers = (0..=SIGNALS as u32)
            .map(|layer| {
                image.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        Self {
            full,
            size,
            scale,
            wanted,
            depth: view("spark ray depth", full, DEPTH_FORMAT),
            surface: view("spark ray surfaces", full, FORMAT),
            guides: [small("spark ray guide"), small("spark ray guide")],
            ages: [view("spark ray age", size, AGE_FORMAT), view("spark ray age", size, AGE_FORMAT)],
            signals: [signal(wanted.reflections), signal(wanted.light), signal(wanted.shadows), signal(wanted.shadows)],
            scratch: [small("spark ray scratch"), small("spark ray scratch")],
            image: image
                .create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() }),
            layers,
            group: None,
            turn: 0,
            age: 0,
        }
    }

    pub(super) fn fits(&self, full: (u32, u32), scale: u32, wanted: Wanted) -> bool {
        self.full == full && self.scale == scale && self.wanted == wanted
    }

    pub(super) fn forget(&mut self) {
        self.age = 0;
    }

    pub(super) fn has_past(&self) -> bool {
        self.age > 0
    }
}

pub(super) struct Smooth {
    layout: wgpu::BindGroupLayout,
    guide: wgpu::RenderPipeline,
    average: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    /// Copies the guide where the surfaces read it.
    keep: wgpu::RenderPipeline,
    view: wgpu::Buffer,
    jobs: wgpu::Buffer,
    nothing: wgpu::TextureView,
}

impl Smooth {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let mut entries = vec![layout_entry(0, uniform_type(false)), layout_entry(1, uniform_type(true)), layout_entry(2, DEPTH_TYPE)];
        entries[1].ty = wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: true,
            min_binding_size: std::num::NonZeroU64::new(size_of::<Job>() as u64),
        };
        entries.extend((3..9).map(|binding| layout_entry(binding, picture_type(wgpu::TextureViewDimension::D2, false))));
        let layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("spark ray smoothing"), entries: &entries });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark ray smoothing"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = crate::gpu_util::wgsl(device, "spark ray smoothing", include_str!("../shaders/raytrace_smooth.wgsl"));
        let made = |entry, targets: &[_]| pipeline(device, (&pipeline_layout, &module), entry, targets);
        Self {
            guide: made("fs_guide", &[FORMAT, AGE_FORMAT]),
            average: made("fs_average", &[FORMAT]),
            blur: made("fs_blur", &[FORMAT]),
            keep: made("fs_keep", &[FORMAT]),
            layout,
            view: uniform(device, "spark ray view", size_of::<ViewUniform>()),
            jobs: uniform(device, "spark ray jobs", JOBS * STRIDE),
            nothing: texture(device, "spark ray nothing", (1, 1), 1, FORMAT).create_view(&Default::default()),
        }
    }

    /// Smooths every picture of `targets` into the layers the surfaces read. `lamps` = the traced ones (0 = free place) and
    /// which of them are new in their place.
    pub(super) fn run(
        &self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        encoder: &mut wgpu::CommandEncoder,
        targets: &mut Targets,
        view: &ViewUniform,
        (lamps, fresh): &([u32; LAMPS], [bool; LAMPS]),
    ) {
        queue.write_buffer(&self.view, 0, bytemuck::bytes_of(view));
        let mut jobs = vec![0u8; JOBS * STRIDE];
        let on = |v: bool| f32::from(u8::from(v));
        for (at, recipe) in RECIPES.iter().enumerate() {
            let fresh = match at {
                SHADOWS => [0.0, on(fresh[0]), on(fresh[1]), on(fresh[2])],
                3 => [on(fresh[3]), on(fresh[4]), on(fresh[5]), on(fresh[6])],
                _ => [0.0; 4],
            };
            let average = [recipe.frames, on(recipe.glossy), 0.0, 0.0];
            let steps = std::iter::once(average).chain(recipe.blurs.iter().map(|&wide| [wide, on(recipe.glossy), recipe.settled, 0.0]));
            for (step, info) in steps.enumerate() {
                let from = (at * 5 + step) * STRIDE;
                jobs[from..from + size_of::<Job>()].copy_from_slice(bytemuck::bytes_of(&Job { info, fresh }));
            }
        }
        queue.write_buffer(&self.jobs, 0, &jobs);

        targets.turn = 1 - targets.turn;
        let (now, then) = (targets.turn, 1 - targets.turn);
        let t = &*targets;
        let group = |guide: &wgpu::TextureView, age: &wgpu::TextureView, signal: &wgpu::TextureView, past: &wgpu::TextureView| {
            let image = wgpu::BindingResource::TextureView;
            let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spark ray smoothing"),
                layout: &self.layout,
                entries: &[
                    entry(0, self.view.as_entire_binding()),
                    entry(
                        1,
                        wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &self.jobs,
                            offset: 0,
                            size: std::num::NonZeroU64::new(size_of::<Job>() as u64),
                        }),
                    ),
                    entry(2, image(&t.depth)),
                    entry(3, image(&t.surface)),
                    entry(4, image(guide)),
                    entry(5, image(&t.guides[then])),
                    entry(6, image(age)),
                    entry(7, image(signal)),
                    entry(8, image(past)),
                ],
            })
        };
        let label = "spark ray smoothing";
        let first = group(&self.nothing, &t.ages[then], &self.nothing, &self.nothing);
        fill(encoder, label, &self.guide, &[(&first, &[0])], &[&t.guides[now], &t.ages[now]]);
        let (guide, age) = (&t.guides[now], &t.ages[now]);
        fill(encoder, label, &self.keep, &[(&group(&self.nothing, age, guide, &self.nothing), &[0])], &[&t.layers[0]]);
        for (at, signal) in t.signals.iter().enumerate() {
            let Some(signal) = signal else { continue };
            // Nobody reads the second picture of lamps while the first has room for all.
            if at == SHADOWS + 1 && lamps[3..].iter().all(|&lamp| lamp == 0) {
                continue;
            }
            let offset = |step: usize| [((at * 5 + step) * STRIDE) as u32];
            let average = group(guide, age, &signal.raw, &signal.past[then]);
            fill(encoder, label, &self.average, &[(&average, &offset(0))], &[&signal.past[now]]);
            let blurs = RECIPES[at].blurs.len();
            let mut from = &signal.past[now];
            for step in 0..blurs {
                let to = if step + 1 == blurs { &t.layers[at + 1] } else { &t.scratch[step % 2] };
                fill(encoder, label, &self.blur, &[(&group(guide, age, from, &self.nothing), &offset(step + 1))], &[to]);
                from = to;
            }
        }
        targets.age = targets.age.saturating_add(1);
    }
}

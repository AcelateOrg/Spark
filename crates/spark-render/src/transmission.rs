//! Screen-space refraction for transmissive materials (glass, water, ice).
//!
//! After the opaque part of the 3D pass, the resolved scene color of the current frame is copied into a texture with a
//! full mip chain. The transparent pass then draws transmissive surfaces (`transmission_shade` in `surface.wgsl`):
//! each samples that copy, offset by the refracted view ray, blurred by the mip level its roughness picks, and tinted
//! by Beer-Lambert absorption over the material thickness. Copying this frame's opaque color (not last frame's SSR
//! history) keeps one glass pane from refracting another glass drawn next to it, and avoids a frame of feedback.
//!
//! TAA shares the opaque copy to identify alpha and additive effects. Without glass it needs just mip zero.
//! A 1x1 stand-in keeps group 0 binding 16 valid when both consumers are off.

use crate::mips::mip_levels;

/// Group-0 binding of the opaque scene copy that transmissive surfaces refract.
pub(crate) const TRANSMISSION_BINDING: u32 = 16;
/// Group-0 binding of the opaque depth that goes with it, for water.
pub(crate) const OPAQUE_DEPTH_BINDING: u32 = 22;

/// The frame's opaque scene copy, sampled by transmissive surfaces.
pub(crate) struct TransmissionTarget {
    pub(crate) size: (u32, u32),
    pub(crate) texture: wgpu::Texture,
    /// All mip levels: roughness picks a level, sharp glass samples level 0.
    pub(crate) view: wgpu::TextureView,
    /// The opaque depth, only while water is drawn.
    pub(crate) depth: Option<(wgpu::Texture, wgpu::TextureView)>,
}

/// The copy and the stand-in bound when there is none.
pub(crate) struct Transmission {
    dummy: wgpu::TextureView,
    dummy_depth: wgpu::TextureView,
    target: Option<TransmissionTarget>,
    /// Changes whenever the bound view changes (allocation, resize, on / off), so the frame bind group is rebuilt.
    pub(crate) generation: u64,
}

impl Transmission {
    pub(crate) fn new(device: &wgpu::Device, scene_format: wgpu::TextureFormat) -> Self {
        let dummy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark transmission dummy"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: scene_format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth = depth_texture(device, (1, 1));
        Self {
            dummy: dummy.create_view(&Default::default()),
            dummy_depth: depth.create_view(&Default::default()),
            target: None,
            generation: 0,
        }
    }

    /// Keep a copy only while needed. Glass requires the mip chain, water the depth; the TAA mask uses mip zero.
    pub(crate) fn sync(
        &mut self,
        device: &wgpu::Device,
        on: bool,
        glass: bool,
        water: bool,
        size: (u32, u32),
        format: wgpu::TextureFormat,
    ) {
        let size = (size.0.max(1), size.1.max(1));
        let levels = if glass { mip_levels(size.0, size.1) } else { 1 };
        let fits = self.target.as_ref().is_some_and(|t| {
            t.size == size && t.depth.is_some() == water && t.texture.format() == format && t.texture.mip_level_count() == levels
        });
        if on && !fits {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("spark transmission color"),
                size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                mip_level_count: levels,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let depth = water.then(|| {
                let depth = depth_texture(device, size);
                let view = depth.create_view(&Default::default());
                (depth, view)
            });
            self.target = Some(TransmissionTarget { size, texture, view, depth });
            self.generation += 1;
        } else if !on && self.target.is_some() {
            self.target = None;
            self.generation += 1;
        }
    }

    /// The target of this frame while glass or TAA needs the opaque scene.
    pub(crate) fn target(&self) -> Option<&TransmissionTarget> {
        self.target.as_ref()
    }

    /// The view group 0 binds at [`TRANSMISSION_BINDING`].
    pub(crate) fn view(&self) -> &wgpu::TextureView {
        self.target.as_ref().map_or(&self.dummy, |t| &t.view)
    }

    /// The view group 0 binds at [`OPAQUE_DEPTH_BINDING`].
    pub(crate) fn depth_view(&self) -> &wgpu::TextureView {
        self.target.as_ref().and_then(|t| t.depth.as_ref()).map_or(&self.dummy_depth, |d| &d.1)
    }
}

fn depth_texture(device: &wgpu::Device, size: (u32, u32)) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("spark opaque depth"),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: crate::consts::DEPTH_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    })
}

//! Graphics levels for a settings menu.
//!
//! A level never invents a look: it takes the settings the game was made with and spends less, or more, on them. A
//! game without reflections has none on "ultra" either.

use crate::render::RenderSettings;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Quality {
    Low,
    Medium,
    /// As the game was made.
    #[default]
    High,
    Ultra,
}

impl Quality {
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];
    pub const NAMES: [&'static str; 4] = ["low", "medium", "high", "ultra"];

    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES.iter().position(|n| *n == name).map(|i| Self::ALL[i])
    }
}

macro_rules! costs {
    ($($field:ident: $ty:ty),* $(,)?) => {
        /// The settings a level changes.
        #[derive(Clone, Copy, Debug, PartialEq)]
        struct Costs { $($field: $ty),* }

        impl Costs {
            fn of(r: &RenderSettings) -> Self {
                Self { $($field: r.$field),* }
            }

            /// Writes `new`; a setting that is no longer the one `written` left was changed by the game since and becomes
            /// its new base.
            fn rebase(&mut self, r: &RenderSettings, written: &Costs) {
                $(if r.$field != written.$field { self.$field = r.$field; })*
            }

            fn write(&self, r: &mut RenderSettings) {
                $(r.$field = self.$field;)*
            }
        }
    };
}

costs!(
    scale: f32,
    msaa: u32,
    shadow_distance: f32,
    shadow_size: u32,
    shadow_cascades: u32,
    light_shadows: u32,
    light_shadow_size: u32,
    light_shadow_updates: u32,
    light_shadow_soft: bool,
    volumetric_light: f32,
    ssr: f32,
    ssgi: f32,
    contact_shadows: f32,
    rt_reflections: f32,
    rt_shadows: bool,
    rt_ao: f32,
    rt_gi: f32,
    rt_distance: f32,
    rt_half_resolution: bool,
    texture_budget: u32,
);

impl Costs {
    fn at(mut self, level: Quality) -> Self {
        // 0 = no limit.
        let budget = |now: u32, limit: u32| if now == 0 { limit } else { now.min(limit) };
        match level {
            Quality::Low => {
                self.scale *= 0.67;
                self.msaa = 1;
                self.shadow_distance *= 0.6;
                self.shadow_size = self.shadow_size.min(1024);
                self.shadow_cascades = self.shadow_cascades.min(2);
                self.light_shadows = self.light_shadows.min(4);
                self.light_shadow_size = self.light_shadow_size.min(256);
                self.light_shadow_updates = budget(self.light_shadow_updates, 2);
                self.light_shadow_soft = false;
                self.volumetric_light = 0.0;
                self.ssr = 0.0;
                self.ssgi = 0.0;
                self.contact_shadows = 0.0;
                self.rt_reflections = 0.0;
                self.rt_shadows = false;
                self.rt_ao = 0.0;
                self.rt_gi = 0.0;
                self.texture_budget = budget(self.texture_budget, 512);
            }
            Quality::Medium => {
                self.msaa = self.msaa.min(2);
                self.shadow_distance *= 0.8;
                self.shadow_size = self.shadow_size.min(2048);
                self.shadow_cascades = self.shadow_cascades.min(3);
                self.light_shadows = self.light_shadows.min(12);
                self.light_shadow_size = self.light_shadow_size.min(512);
                self.light_shadow_updates = budget(self.light_shadow_updates, 6);
                self.ssgi = 0.0;
                self.rt_gi = 0.0;
                self.rt_distance *= 0.6;
                self.rt_half_resolution = true;
                self.texture_budget = budget(self.texture_budget, 1024);
            }
            Quality::High => {}
            Quality::Ultra => {
                self.shadow_distance *= 1.5;
                self.shadow_size = (self.shadow_size * 2).clamp(1, 4096).max(self.shadow_size);
                self.light_shadow_size = (self.light_shadow_size * 2).clamp(1, 1024).max(self.light_shadow_size);
                self.light_shadow_updates = 0;
                self.texture_budget = self.texture_budget.saturating_mul(2);
            }
        }
        self
    }
}

/// The level in force and the settings of the game under it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct QualityState {
    level: Quality,
    /// What the game set, and what the level made of it.
    base: Option<(Costs, Costs)>,
}

impl RenderSettings {
    pub fn quality(&self) -> Quality {
        self.quality.level
    }

    /// Changes the graphics level. Settings the game changes later are the base of the next change.
    pub fn set_quality(&mut self, level: Quality) {
        let base = match self.quality.base {
            Some((mut base, written)) => {
                base.rebase(self, &written);
                base
            }
            None => Costs::of(self),
        };
        let written = base.at(level);
        written.write(self);
        self.quality = QualityState { level, base: Some((base, written)) };
    }
}

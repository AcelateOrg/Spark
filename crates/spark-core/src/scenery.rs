//! Water and foliage as components of scene objects, so that a level carries them without a script.
//!
//! [`WaterComponent`] becomes a volume of `physics.water` with a drawn surface; [`FoliageComponent`] becomes a growing
//! [`crate::instances`] set. What they make is transient: the scene file keeps only the components.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::instances::{Growth, InstanceOptions, Mask};
use crate::physics::{Water, Waves};
use crate::plants::{Plant, PlantKind};
use crate::scene::ObjectId;
use crate::terrain::TerrainId;
use crate::water::WaterLook;
use crate::{Color, Mat4, Vec2, Vec3, World};

/// Water in a box under the object: a pool, a lake, a sea. Its surface is at the object, bodies float in it.
#[derive(Clone, Copy, Debug, PartialEq, spark_reflect::Reflect)]
pub struct WaterComponent {
    /// Width, depth below the surface and length in metres.
    #[reflect(unit = "m")]
    pub size: Vec3,
    /// The color deep water has.
    pub color: Color,
    /// How far one can see through the water.
    #[reflect(unit = "m", range = 0.05..=500.0)]
    pub clarity: f32,
    /// Foam at the shore and on steep waves.
    #[reflect(range = 0.0..=1.0)]
    pub foam: f32,
    /// Strength of the small ripples; 0 is a mirror.
    #[reflect(range = 0.0..=4.0)]
    pub ripples: f32,
    /// Strength of the moving light on the floor.
    #[reflect(range = 0.0..=2.0)]
    pub caustics: f32,
    /// Reflect the shore and what floats exactly: the scene is drawn once more for it.
    #[reflect(default = false)]
    pub mirror: bool,
    /// Height of the waves; 0 is flat water. They run along the object's X axis.
    #[reflect(unit = "m", range = 0.0..=50.0)]
    pub wave_height: f32,
    /// Length of the main wave.
    #[reflect(unit = "m", range = 0.1..=1000.0)]
    pub wave_length: f32,
    /// Speed of the main wave.
    #[reflect(unit = "m/s", range = 0.0..=100.0)]
    pub wave_speed: f32,
    /// Velocity of the water itself; it carries floating bodies.
    #[reflect(unit = "m/s")]
    pub flow: Vec3,
    /// Mass of a cubic metre in kg; fresh water has 1000.
    #[reflect(range = 1.0..=20000.0)]
    pub density: f32,
    /// How quickly the water takes a body along (1/s).
    #[reflect(range = 0.0..=100.0)]
    pub drag: f32,
}

impl Default for WaterComponent {
    fn default() -> Self {
        let look = WaterLook::default();
        Self {
            size: Vec3::new(40.0, 6.0, 40.0),
            color: look.color,
            clarity: look.clarity,
            foam: look.foam,
            ripples: look.ripples,
            caustics: look.caustics,
            mirror: look.mirror,
            wave_height: 0.1,
            wave_length: 8.0,
            wave_speed: 2.0,
            flow: Vec3::ZERO,
            density: 1000.0,
            drag: 2.0,
        }
    }
}

impl WaterComponent {
    /// The volume at the place of its object. A volume is a box along the world axes: a turned object only turns its
    /// waves.
    pub fn volume(&self, place: &Mat4) -> Water {
        let at = place.w_axis.truncate();
        let scale = Vec3::new(place.x_axis.truncate().length(), place.y_axis.truncate().length(), place.z_axis.truncate().length());
        let size = (self.size * scale).abs().max(Vec3::splat(0.01));
        let half = Vec3::new(size.x * 0.5, 0.0, size.z * 0.5);
        Water {
            min: at - half - Vec3::Y * size.y,
            max: at + half + Vec3::Y * (self.wave_height.abs() + 1.0),
            level: at.y,
            density: self.density.max(1.0),
            drag: self.drag.max(0.0),
            angular_drag: self.drag.max(0.0) * 0.25,
            flow: self.flow,
            pattern: Vec3::ZERO,
            waves: (self.wave_height > 0.0).then(|| Waves {
                amplitude: self.wave_height,
                length: self.wave_length.max(0.1),
                speed: self.wave_speed,
                direction: place.x_axis.truncate(),
            }),
            look: Some(WaterLook {
                color: self.color,
                clarity: self.clarity,
                foam: self.foam,
                ripples: self.ripples,
                caustics: self.caustics,
                mirror: self.mirror,
            }),
        }
    }
}

/// Grass, trees or stones that grow by themselves on the terrain of the object or of the nearest object above it.
#[derive(Clone, Debug, PartialEq, spark_reflect::Reflect)]
pub struct FoliageComponent {
    /// `grass`, `flowers`, `bush`, `tree`, `pine`, or the path of a model.
    pub plant: String,
    /// Plants per square metre.
    #[reflect(range = 0.0..=400.0)]
    pub density: f32,
    /// How far from the camera they are drawn.
    #[reflect(unit = "m", range = 1.0..=10000.0)]
    pub distance: f32,
    /// Height of a built-in plant in metres; 0 keeps its usual height.
    #[reflect(unit = "m", range = 0.0..=200.0)]
    pub height: f32,
    /// Size of the smallest and of the largest one.
    pub size: Vec2,
    /// Steepest ground they grow on, in degrees.
    #[reflect(range = 0.0..=90.0)]
    pub slope: f32,
    /// Lowest and highest ground they grow on.
    #[reflect(unit = "m")]
    pub altitude: Vec2,
    /// Terrain layers they grow on, one bit each.
    pub layers: u32,
    /// Size of the groups they stand in; 0 spreads them evenly.
    #[reflect(unit = "m", range = 0.0..=1000.0)]
    pub patches: f32,
    /// Leans them with the ground: 0 upright, 1 along its normal.
    #[reflect(range = 0.0..=1.0)]
    pub align: f32,
    /// Picture over the terrain that says where they grow: white is everywhere, black is nowhere.
    pub mask: String,
    /// Another number, another arrangement.
    pub seed: u32,
    /// Bodies run into the trunks.
    pub solid: bool,
}

impl Default for FoliageComponent {
    fn default() -> Self {
        Self {
            plant: "grass".into(),
            density: 5.0,
            distance: 90.0,
            height: 0.0,
            size: Vec2::new(0.8, 1.25),
            slope: 40.0,
            altitude: Vec2::new(-10000.0, 10000.0),
            layers: 0b1111,
            patches: 0.0,
            align: 0.3,
            mask: String::new(),
            seed: 1,
            solid: false,
        }
    }
}

#[derive(Debug)]
struct Grown {
    spec: FoliageComponent,
    ground: TerrainId,
    pattern: ObjectId,
    sets: Vec<ObjectId>,
    mask: Option<Arc<Mask>>,
}

/// What the components of the scene made.
#[derive(Debug, Default)]
pub struct Scenery {
    waters: BTreeMap<ObjectId, (WaterComponent, Mat4, u64)>,
    foliage: BTreeMap<ObjectId, Grown>,
}

impl Scenery {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The terrain a `foliage` component grows on and the density map it has.
    pub fn foliage_of(&self, owner: ObjectId) -> Option<(TerrainId, Option<Arc<Mask>>)> {
        self.foliage.get(&owner).map(|g| (g.ground, g.mask.clone()))
    }

    /// The volume of `physics.water` that belongs to an object with a `water` component.
    pub fn water_of(&self, owner: ObjectId) -> Option<u64> {
        self.waters.get(&owner).map(|w| w.2)
    }
}

/// Brings the made things in line with the components, before physics and before drawing.
pub(crate) fn sync(world: &mut World) {
    sync_waters(world);
    sync_foliage(world);
}

pub(crate) fn sync_waters(world: &mut World) {
    let wanted: Vec<(ObjectId, WaterComponent, Mat4)> = world
        .scene
        .iter()
        .filter_map(|(id, o)| Some((id, o.water?)))
        .filter(|(id, _)| world.scene.is_visible(*id))
        .map(|(id, w)| (id, w, world.scene.world_matrix(id)))
        .collect();
    if wanted.is_empty() && world.scenery.waters.is_empty() {
        return;
    }
    let pattern = world.origin.at();
    let mut old = std::mem::take(&mut world.scenery.waters);
    for (id, spec, place) in wanted {
        let entry = match old.remove(&id) {
            Some(e) if world.physics().water(e.2).is_some() => {
                if (e.0 != spec || e.1 != place)
                    && let Some(w) = world.physics_mut().water_mut(e.2)
                {
                    *w = Water { pattern, ..spec.volume(&place) };
                }
                (spec, place, e.2)
            }
            _ => (spec, place, world.physics_mut().add_water(Water { pattern, ..spec.volume(&place) })),
        };
        world.scenery.waters.insert(id, entry);
    }
    for (_, _, handle) in old.into_values() {
        world.physics_mut().remove_water(handle);
    }
}

fn ground_of(world: &World, id: ObjectId) -> Option<TerrainId> {
    let mut at = Some(id);
    while let Some(o) = at {
        if let Some(t) = world.terrain_for_object(o) {
            return Some(t);
        }
        at = world.scene.get(o)?.parent();
    }
    None
}

fn sync_foliage(world: &mut World) {
    let wanted: Vec<(ObjectId, FoliageComponent, TerrainId)> = world
        .scene
        .iter()
        .filter_map(|(id, o)| o.foliage.as_ref().map(|f| (id, f)))
        .filter(|(id, _)| world.scene.is_visible(*id))
        .filter_map(|(id, f)| Some((id, f.clone(), ground_of(world, id)?)))
        .collect();
    if wanted.is_empty() && world.scenery.foliage.is_empty() {
        return;
    }
    let mut old = std::mem::take(&mut world.scenery.foliage);
    for (id, spec, ground) in wanted {
        let grown = match old.remove(&id) {
            Some(g) if g.spec == spec && g.ground == ground && world.scene.contains(g.pattern) => g,
            before => {
                if let Some(g) = before {
                    drop_foliage(world, &g);
                }
                match grow(world, &spec, ground) {
                    Ok((pattern, sets, mask)) => Grown { spec, ground, pattern, sets, mask },
                    Err(e) => {
                        let name = world.scene.get(id).map_or_else(String::new, |o| o.name.clone());
                        log::error!("foliage of '{name}': {e}");
                        // Remembered with no plants, so the message comes once and not every frame.
                        let empty = world.scene.add(crate::Object { transient: true, visible: false, ..crate::Object::empty() });
                        Grown { spec, ground, pattern: empty, sets: Vec::new(), mask: None }
                    }
                }
            }
        };
        world.scenery.foliage.insert(id, grown);
    }
    for g in old.into_values() {
        drop_foliage(world, &g);
    }
}

fn drop_foliage(world: &mut World, grown: &Grown) {
    let mut meshes = Vec::new();
    for &id in &grown.sets {
        if let Some(o) = world.scene.get(id)
            && PlantKind::from_name(&grown.spec.plant).is_some()
        {
            meshes.extend(o.mesh.into_iter().chain(o.lod.iter().map(|l| l.1)));
        }
    }
    if world.scene.contains(grown.pattern) {
        world.destroy_object(grown.pattern);
    }
    // The meshes of a model belong to the model; those of a plant were made for this set alone.
    for mesh in meshes {
        world.assets.free_mesh(mesh);
    }
}

fn load_mask(world: &World, path: &str) -> Result<Mask, String> {
    let full = crate::vfs::jail(&world.assets.root, path)?;
    let image = crate::ImageData::load(&full)?;
    image.validate()?;
    let side = image.width.min(image.height).clamp(2, 2048);
    let texel = |i: u32, n: u32| (u64::from(i) * u64::from(n) / u64::from(side)) as u32;
    let mut values = Vec::with_capacity((side * side) as usize);
    for y in 0..side {
        for x in 0..side {
            values.push(image.pixel(texel(x, image.width), texel(y, image.height))[0]);
        }
    }
    Ok(Mask { side: side as usize, values })
}

/// The object of a planting, its patches and its mask.
type Planted = (ObjectId, Vec<ObjectId>, Option<Arc<Mask>>);

fn grow(world: &mut World, spec: &FoliageComponent, ground: TerrainId) -> Result<Planted, String> {
    let mask = if spec.mask.is_empty() { None } else { Some(Arc::new(load_mask(world, &spec.mask)?)) };
    let kind = PlantKind::from_name(&spec.plant);
    let mut solid = None;
    let root = if let Some(kind) = kind {
        let mut plant = Plant::new(kind);
        if spec.height > 0.0 {
            plant.height = spec.height;
        }
        solid = kind.trunk().map(|(r, h)| (r * plant.height / kind.height(), h * plant.height / kind.height()));
        world.spawn_plant(&plant)
    } else {
        let model = world.assets.load_model(&spec.plant)?;
        let root = crate::animation::spawn_model(world, model, None).ok_or("the model has no mesh")?;
        let bounds = world.scene.get(root).and_then(|o| o.mesh).map(|m| world.assets.mesh_bounds(m)).filter(|b| !b.is_empty());
        if let Some(b) = bounds {
            solid = Some((b.size().x.max(b.size().z) * 0.5, b.max.y));
        }
        root
    };
    let small = matches!(kind, Some(PlantKind::Grass | PlantKind::Flowers));
    let options = InstanceOptions {
        distance: spec.distance.max(1.0),
        thin_from: if small { 0.4 } else { InstanceOptions::default().thin_from },
        cell: InstanceOptions::cell_for(spec.density),
        solid: solid.filter(|(r, h)| spec.solid && *r > 0.0 && *h > 0.0),
        ..InstanceOptions::default()
    };
    let growth = Growth {
        terrain: Some(ground),
        density: spec.density.clamp(0.0, 400.0),
        seed: spec.seed,
        scale: (spec.size.x.max(0.01), spec.size.y.max(0.01)),
        slope: (0.0, spec.slope),
        height: (spec.altitude.x, spec.altitude.y),
        layers: spec.layers,
        align: spec.align,
        patches: if spec.patches > 0.0 { (spec.patches, 1.0) } else { Growth::default().patches },
        mask: mask.clone(),
        ..Growth::default()
    };
    let sets = crate::instances::from_object(world, root, options, Some(&growth));
    let mut queue = vec![root];
    while let Some(id) = queue.pop() {
        if let Some(o) = world.scene.get_mut(id) {
            o.transient = true;
            queue.extend_from_slice(o.child_ids());
        }
    }
    let home = world.terrains.get(ground).and_then(|t| t.object());
    let _ = world.scene.set_parent(root, home);
    Ok((root, sets, mask))
}

impl World {
    /// Shows another density map for a `foliage` component without changing the component: a painting tool.
    /// `changed` is the touched part of the terrain in metres; `None` is all of it.
    pub fn preview_foliage_mask(&mut self, owner: ObjectId, mask: Arc<Mask>, changed: Option<(Vec2, Vec2)>) {
        if let Some(g) = self.scenery.foliage.get_mut(&owner) {
            g.mask = Some(mask.clone());
            for &set in &g.sets {
                self.instances.set_mask(set, mask.clone(), changed);
            }
        }
    }

    /// Grows the plants of a component again from its own settings.
    pub fn reload_foliage(&mut self, owner: ObjectId) {
        if let Some(g) = self.scenery.foliage.remove(&owner) {
            drop_foliage(self, &g);
        }
    }

    /// Whether the picture still gets finer by itself with more frames: plants growing, terrain pieces being built.
    pub fn view_is_growing(&self) -> bool {
        self.instances.is_growing() || self.terrains.iter().any(|(_, t)| t.is_building())
    }

    /// Makes what the components of the scene show but do not store: decals, texts, terrain pieces, water, plants. A
    /// running game does this every frame; a tool that only draws a scene calls it before drawing.
    pub fn prepare_view(&mut self) {
        crate::decal::sync_components(self);
        crate::label::update(self);
        self.update_terrains();
        sync(self);
        crate::hair::sync(self);
        crate::blocks::build::sync(self);
        crate::solid::sync(self);
        crate::instances::update(self);
        crate::water::update(self);
    }
}

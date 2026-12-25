//! Spark Engine - Core: world data, scene, math, input, time.
//!
//! Conventions (used everywhere in Spark):
//! - 3D: Y-up, right-handed, 1 unit = 1 meter. Canvas and default 2D physics: Y-down.
//! - Objects and cameras look along their local -Z axis.
//! - Angles are in radians (camera FOV is in degrees).
//! - Colors are sRGB 0..1, like CSS / three.js.
#![forbid(unsafe_code)]

pub use spark_anim::anim_graph;
pub use spark_types::actions;
pub mod animation;
pub mod assets;
pub mod atmosphere;
pub mod audio;
pub mod branding;
pub mod camera;
pub mod camera_rig;
pub use spark_ui::canvas;
pub use spark_ui::drag;
pub use spark_ui::shape;
pub mod character;
pub use spark_types::clock;
pub mod cloth;
pub mod soft;
pub mod solid;
pub use spark_types::color;
pub mod command;
pub mod compute;
pub mod console;
pub mod crash;
pub mod crowd;
pub mod curve;
pub mod data_file;
pub mod debug;
pub mod decal;
pub mod destruction;
pub mod doc;
pub mod events;
pub mod impostor;
pub mod instances;
pub mod label;
pub mod record;
pub use spark_import::blend;
pub use spark_import::fbx;
pub mod file_tx;
pub mod game;
pub mod garment;
pub mod gi_bake;
pub mod hair;
pub mod history;
pub mod lightmap;
pub use spark_types::input;
pub use spark_types::material;
pub mod math;
pub use spark_types::mesh;
pub mod mesh_source;
pub use spark_anim::motion;
pub use spark_import::model;
pub use spark_import::model_import;
pub mod mods;
pub mod names;
pub mod native;
pub mod nav;
pub mod node_id;
pub mod noise;
pub use spark_types::pad_motion;
pub use spark_types::panics;
pub mod particles;
pub mod particles2d;
pub mod paths;
pub mod phases;
pub mod physics;
pub mod physics2d;
pub mod pick;
pub mod plants;
pub mod profile;
pub(crate) use spark_types::reflect;
pub use spark_types::rumble;
pub mod blocks;
pub mod lips;
pub mod locale;
pub mod origin;
pub mod quality;
pub mod reflection_probe;
pub mod registry;
pub mod render;
pub mod rewind;
pub mod rope;
pub mod scene;
mod scene_lookup;
pub mod scenery;
pub mod schedule;
pub mod sequence;
pub mod shader;
pub mod shader_graph;
pub mod simplify;
pub mod skeleton2d;
pub mod snapshot;
pub mod spline;
pub mod stream;
pub mod subtitles;
pub mod surface;
pub mod tasks;
pub mod terrain;
pub mod ui_file;
pub mod ui_surface;
pub use spark_import::texture_import;
pub use spark_ui::text;
pub mod tilegrid;
pub mod time;
pub mod trail;
pub use spark_ui::ui;
pub mod vehicle;
pub use spark_types::vfs;
pub use spark_types::virtual_mesh;
pub use spark_types::web_disk;
pub mod video;
pub mod view;
pub mod water;
pub mod windows;
pub mod world;
pub mod zones;

pub use glam::{self, EulerRot, Mat3, Mat4, Quat, Vec2, Vec3, Vec4, vec2, vec3, vec4};
pub use spark_codecs::{bc7, sha256};

pub use animation::{AnimParams, Animator};
pub use assets::{
    AssetGuid, Assets, CUBE_FACES, CubemapId, GuidEntry, GuidStore, IMPORT_CACHE_FILE, ImageData, ImportStats, MAX_IMAGE_SIDE, MeshId,
    TextureId, guid_of_reference, is_guid_reference,
};
pub use audio::{
    Audio, AudioBackend, AudioCommand, BusEffects, BusId, PlayParams, PlaylistId, ReverbPreset, ReverbZoneId, SoundEmitter, SoundId,
    SoundSource,
};
pub use blocks::Blocks;
pub use branding::{BadgeParams, BadgeState, Branding, SPARK_URL, Splash};
pub use camera::{Camera, CameraNode};
pub use camera_rig::{CameraRig, CameraRigComponent, CameraRigKind, CameraRigMode, CameraRigs, Shake, damp, damping_alpha};
pub use canvas::{Align, Batch, Canvas, CanvasTexture, Layer, LayerData, Light2d, SpriteParams, TextParams, Vertex2D};
pub use character::{CROUCH_HEIGHT_RATIO, Character, CharacterOptions, CharacterStep};
pub use cloth::{Cloth, ClothCollider, ClothSphere};
pub use color::Color;
pub use command::{Applied, Command, CommandError, ComponentState, MeshDoc, MeshState, NodeDoc, SceneDoc};
pub use curve::{ColorStop, Curve, CurveKey, Ease, gradient};
pub use debug::{DebugLine, DebugOverlay};
pub use decal::DecalComponent;
pub use destruction::{BreakEvent, Chunk, Destructible, DestructibleOptions, DestructibleShape, Destruction};
pub use doc::{Environment, FileKind, FileNode, InstantiateError, Instantiated, SceneFile};
pub use events::{EventBus, ListenerId};
pub use game::{Game, run_frame, run_frame_fixed};
pub use history::{Entry, History};
pub use input::{Gamepad, Input, Key, MouseButton, PadAxis, PadButton};
pub use material::{MATERIAL_ASSETS, Material};
pub use math::look_rotation;
pub use mesh::{Aabb, MeshData, ShapeHint, SurfaceOpts, Vertex};
pub use mesh_source::MeshSource;
pub use model::{ModelData, ModelId};
pub use motion::{MotionDatabase, MotionMatch, MotionMatchingSpec, MotionTarget};
pub use nav::{NavAgent, NavObstacle};
pub use node_id::{InvalidNodeId, NodeId};
pub use particles2d::{Emitter2d, MAX_PARTICLES_2D, ParticleSpec2d, Particles2d};
pub use phases::{FramePhase, PhaseLog, PhaseOwner, frame_phases, frame_schedule};
pub use physics::{
    Body, BodyKind, CharacterMove, ColliderPart, Collision, Joint, JointKind, JointMotor, Physics, PhysicsBackend, QueryOptions, RayHit,
    Shape, Water, WaterEvent, Waves, layer_name,
};
pub use physics2d::{
    Body2d, CharacterConfig2d, CharacterMove2d, ColliderPart2d, Hit2d, Joint2d, Outline2d, Physics2d, PhysicsBackend2d, Shape2d,
};
pub use pick::PickHit;
pub use profile::{FrameProfile, FrameReport, Phase, SystemTiming};
pub use reflection_probe::ReflectionProbeComponent;
pub use render::{PassSize, PostPass, RenderSettings, TextureFilter};
pub use rope::{Rope, RopeEnd, RopeOptions};
pub use scene::{Fog, Light, LightKind, Object, ObjectId, Scene, ScriptComponent, Sky, Sun, Transform};
pub use scenery::{FoliageComponent, WaterComponent};
pub use schedule::{Scheduler, TimerId};
pub use shader::{Param, ParamType, ShaderData, ShaderId, ShaderKind};
pub use skeleton2d::{Animation2d, Bone2d, BonePose2d, Skeleton2d, SkeletonRuntime2d, Skeletons2d};
pub use snapshot::{Snapshot, SnapshotError, SnapshotRing};
pub use soft::SoftBody;
pub use solid::Solid;
pub use stream::StreamStats;
pub use terrain::{Terrain, TerrainComponent, TerrainId, TerrainLayer, TerrainSpec, Terrains};
pub use text::{FontId, Fonts};
pub use time::Time;
pub use ui::{Rect, Ui, UiStyle};
pub use vehicle::{
    Balance, Control, Differential, Drivetrain, Medium, Thruster, Tire, TorquePoint, Tracks, Vehicle, VehicleInput, VehicleTuning, Wheel,
    WheelState, Wing,
};
pub use video::{Video, VideoId, VideoOptions, Videos};
pub use world::{Cursor, Level, ScriptFailure, ServeSettings, WindowSettings, World};

/// Engine version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

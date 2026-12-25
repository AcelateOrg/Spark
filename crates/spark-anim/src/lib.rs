//! Skeletal animation, state machines, IK, motion matching, and 2D skeletons for Spark Engine.
#![forbid(unsafe_code)]

pub mod anim_graph;
pub mod animation;
pub mod bones;
pub mod full_body;
pub mod motion;
pub mod skeleton2d;

pub use animation::{AnimParams, Animator};
pub use motion::{MotionDatabase, MotionMatch, MotionMatchingSpec, MotionTarget};
pub use skeleton2d::{Animation2d, Bone2d, BonePose2d, Skeleton2d, SkeletonRuntime2d, Skeletons2d};

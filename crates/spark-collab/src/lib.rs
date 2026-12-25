//! Several people edit one Spark project at the same time (ADR 0018).
//!
//! No GUI is in here and no scene is drawn: the editor shows what this crate knows. One editor is the host. It puts the
//! operations of everyone in one order and keeps the files; the others connect to it over `spark-net`.
//!
//! - [`model`]: a scene as nodes and operations on them, the same result in every editor;
//! - [`Replica`]: one editor's copy with its own operations on top of what the host confirmed;
//! - [`Mirror`]: between a copy and the live `World` the editor shows;
//! - [`Session`]: the connection, the people, the files of the project, on its own thread;
//! - [`merge`]: two changes of one file.
#![forbid(unsafe_code)]

mod client;
mod files;
mod invite;
pub mod merge;
mod mirror;
pub mod model;
mod order;
mod pipe;
mod protocol;
mod replica;
mod server;
mod session;
mod wire;

pub use files::{backup_folder, check_path, is_shared};
pub use invite::{Invite, invite_line, new_password};
pub use mirror::{Mirror, Written, can_hang};
pub use model::{Change, Model, Op, Rollback, squash};
pub use protocol::{Camera, DocEvent, Person, Presence, Refusal, Uid};
pub use replica::{Replica, Update};
pub use session::{Ask, Difference, HostOptions, JoinOptions, News, Session, State};
pub use spark_net::Reach;

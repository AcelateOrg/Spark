//! Stable node ids (ADR 0003, ADR 0005): the name commands, scene files and devtools use for an object.
//!
//! An id is a string of 1 to 32 characters of `[a-z0-9_-]`; generated ones are 8 lowercase hex digits. Unlike
//! [`ObjectId`] (slot + generation) it survives a delete followed by an undo, and it is what a saved scene stores.
//!
//! Ids are **lazy**: an object made by a script has none until something needs one (a command, a dump, a save),
//! see [`World::node_id`]. Once assigned it stays with the object for the session. The lookup table
//! (`NodeId -> ObjectId`) lives in [`World`]. Destruction releases exactly the matching generation; lookups
//! also validate against the scene after direct arena edits.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use crate::scene::ObjectId;
use crate::world::World;

/// Stable string id of a node. Cheap to clone.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(Arc<str>);

/// The text is not a valid node id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidNodeId(pub String);

impl fmt::Display for InvalidNodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid node id {:?}: use 1 to {} characters of a-z, 0-9, '_' or '-'", self.0, NodeId::MAX_LEN)
    }
}

impl std::error::Error for InvalidNodeId {}

impl NodeId {
    /// Longest accepted id.
    pub const MAX_LEN: usize = 32;

    /// Validates `s` (`[a-z0-9_-]{1,32}`).
    pub fn new(s: &str) -> Result<Self, InvalidNodeId> {
        let ok = !s.is_empty()
            && s.len() <= Self::MAX_LEN
            && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if ok { Ok(Self(Arc::from(s))) } else { Err(InvalidNodeId(s.to_string())) }
    }

    /// A path of node ids through prefab instances: `"inner/leaf"` is the node `leaf` of the prefab that the instance
    /// node `inner` stands for (prefab format v2). Every segment is a valid id; the whole path has no length limit. A
    /// path is the *key* of a node inside an expanded prefab ([`crate::doc::PrefabMember::node`]); it is never the id of
    /// a node of a world.
    pub fn path(s: &str) -> Result<Self, InvalidNodeId> {
        for seg in s.split('/') {
            Self::new(seg).map_err(|_| InvalidNodeId(s.to_string()))?;
        }
        Ok(Self(Arc::from(s)))
    }

    /// `self/inner`: the node `inner` (an id or a path) inside the prefab that the instance node `self` stands for.
    pub fn join(&self, inner: &NodeId) -> NodeId {
        Self(Arc::from(format!("{}/{}", self.0, inner.0)))
    }

    /// The ids of a path, outermost instance first (one for a plain id).
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    /// True for a path with more than one segment.
    pub fn is_path(&self) -> bool {
        self.0.contains('/')
    }

    /// The reserved address of the scene environment (sun, ambient, background, fog, sky). It is not a node: only
    /// `SetProperty` accepts it. [`NodeId::new`] never produces it, so no node can have it as an id.
    pub const ENVIRONMENT: &'static str = "@environment";

    /// The address of the scene environment ([`NodeId::ENVIRONMENT`]).
    pub fn environment() -> Self {
        Self(Arc::from(Self::ENVIRONMENT))
    }

    pub fn is_environment(&self) -> bool {
        &*self.0 == Self::ENVIRONMENT
    }

    /// Like [`NodeId::new`] but also accepts `@environment`: for the places where a command names a node.
    pub fn address(s: &str) -> Result<Self, InvalidNodeId> {
        if s == Self::ENVIRONMENT { Ok(Self::environment()) } else { Self::new(s) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for NodeId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// `NodeId -> ObjectId` table plus the id generator. Owned by [`World`].
#[derive(Debug)]
pub(crate) struct NodeIndex {
    map: HashMap<NodeId, ObjectId>,
    /// splitmix64 state. Fixed seed: generated ids are deterministic for a given sequence of requests, and a new id
    /// never equals a live one (checked on generation).
    state: u64,
}

impl Default for NodeIndex {
    fn default() -> Self {
        Self { map: HashMap::new(), state: 0x5EED_5A9B_C0DE_1234 }
    }
}

impl NodeIndex {
    /// A staged replacement may already have rebound the same name to a new generation.
    /// Only erase this object's own binding, without visiting every node in the scene.
    pub(crate) fn unbind(&mut self, owner: ObjectId, node: Option<&NodeId>) -> bool {
        if let Some(node) = node
            && self.map.get(node) == Some(&owner)
        {
            self.map.remove(node);
            return true;
        }
        false
    }

    pub(crate) fn clear(&mut self) {
        self.map.clear();
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

impl World {
    /// The live object with this node id.
    pub fn find_node(&self, id: &NodeId) -> Option<ObjectId> {
        let oid = *self.nodes.map.get(id)?;
        (self.scene.get(oid)?.node_id.as_ref() == Some(id)).then_some(oid)
    }

    /// The node id of an object, assigning a fresh one the first time. `None` when the object does not exist.
    pub fn node_id(&mut self, oid: ObjectId) -> Option<NodeId> {
        if let Some(id) = self.scene.get(oid)?.node_id.clone() {
            return Some(id);
        }
        let id = self.fresh_node_id(&|_| false);
        self.bind_node(oid, id.clone());
        Some(id)
    }

    /// The node id of an object if it already has one (never assigns).
    pub fn node_id_of(&self, oid: ObjectId) -> Option<&NodeId> {
        self.scene.get(oid)?.node_id.as_ref()
    }

    /// A random-looking 8 hex digit id that no live node and no id for which `taken` is true uses.
    pub fn fresh_node_id(&mut self, taken: &dyn Fn(&NodeId) -> bool) -> NodeId {
        loop {
            let id = NodeId(Arc::from(format!("{:08x}", (self.nodes.next_u64() >> 32) as u32)));
            if self.find_node(&id).is_none() && !taken(&id) {
                return id;
            }
        }
    }

    /// Starts the id generator somewhere else. Two people (or an editor and an agent) who open the same file and add
    /// nodes must not create the same ids, or merging their work gives duplicates. Games keep the fixed start: their
    /// runs are reproducible.
    pub fn randomize_node_ids(&mut self) {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(std::process::id());
        self.nodes.state = h.finish();
    }

    /// Gives `oid` the id (the caller checked it is free).
    pub(crate) fn bind_node(&mut self, oid: ObjectId, id: NodeId) {
        let len = self.nodes.map.len();
        if len > 64 && len > 2 * self.scene.len() {
            let scene = &self.scene;
            self.nodes.map.retain(|k, v| scene.get(*v).and_then(|o| o.node_id.as_ref()) == Some(k));
        }
        if let Some(o) = self.scene.get_mut(oid) {
            // Raw arena edits can leave a dormant prefab record. Binding a new object is not undo.
            self.prefabs.forget_many([&id]);
            self.nodes.unbind(oid, o.node_id());
            o.node_id = Some(id.clone());
            self.nodes.map.insert(id, oid);
        }
    }
}

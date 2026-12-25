use mlua::{AnyUserData, Lua, ObjectLike, Value};
use serde_json::{Value as Json, json};
use spark_core::glam::{Quat, Vec3};
use spark_core::{NodeId, ObjectId};

use super::*;
use crate::types::Obj;

/// The wire keeps absolute places, so players whose worlds have moved apart ([`spark_core::origin`]) understand each
/// other. `offset` is [`spark_core::origin::offset`] of the object.
pub(super) fn mm(v: Vec3, offset: Vec3) -> [i32; 3] {
    let q = |x: f32, o: f32| ((f64::from(x) + f64::from(o)) * 1000.0).round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
    [q(v.x, offset.x), q(v.y, offset.y), q(v.z, offset.z)]
}

/// The opposite of [`mm`].
pub(super) fn near(mm: [i32; 3], offset: Vec3) -> Vec3 {
    let p = |i: usize| (f64::from(mm[i]) / 1000.0 - f64::from(offset[i])) as f32;
    Vec3::new(p(0), p(1), p(2))
}

pub(super) fn offset_of(lua: &Lua, oid: ObjectId) -> LuaResult<Vec3> {
    with(lua, |w| Ok(spark_core::origin::offset(w, oid)))
}

/// The opposite of [`quat16`].
pub(super) fn unquat16(q: [i16; 4]) -> Quat {
    let q = Quat::from_array(q.map(|v| f32::from(v) / 32767.0));
    if q.length_squared() > 1e-6 { q.normalize() } else { Quat::IDENTITY }
}

/// Rotation as four 16-bit numbers, the sign chosen so that `w` is not negative.
pub(super) fn quat16(q: Quat) -> [i16; 4] {
    let q = if q.w < 0.0 { -q } else { q };
    let c = |x: f32| (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
    [c(q.x), c(q.y), c(q.z), c(q.w)]
}

/// A replicated object on the host.
/// What the clients hear about an object besides the object.
pub(super) struct Told<'a> {
    pub owner: u32,
    pub sync: &'a [String],
    pub always: bool,
}

pub(super) fn spawn_message(lua: &Lua, oid: ObjectId, index: u16, incarnation: u32, told: Told) -> LuaResult<(NodeId, Json)> {
    with(lua, |w| {
        let node = w.node_id(oid).ok_or_else(dead)?;
        let parent = w.scene.get(oid).and_then(|o| o.parent()).and_then(|p| w.node_id(p));
        let mut doc = spark_core::doc::capture_subtrees(w, &[oid]);
        for n in &mut doc.nodes {
            // Expanded: the client builds exactly these objects, with these ids.
            n.member = None;
            n.prefab = None;
        }
        if let Some(root) = doc.nodes.first_mut() {
            root.parent = None;
        }
        let text = spark_scene::to_string(&doc).map_err(|e| {
            rt(format!(
                "net.replicate: the object cannot be sent ({e}); objects made of files, primitives (Mesh.cube, ...) and prefabs can, meshes and textures made by code cannot"
            ))
        })?;
        let mut msg = json!({ "node": node.as_str(), "index": index, "incarnation": incarnation, "owner": told.owner, "parent": parent.map(|p| p.as_str().to_string()), "scene": text });
        // For a client that has to go on as the host.
        if !told.sync.is_empty() {
            msg["sync"] = json!(told.sync);
        }
        if told.always {
            msg["always"] = json!(true);
        }
        let size = msg.to_string().len();
        if size > spark_net::MAX_MESSAGE {
            return Err(rt(format!(
                "net.replicate: the object with its children takes {} KiB, at most {} KiB can be sent; replicate its parts one by one or make them a prefab each side spawns",
                size.div_ceil(1024),
                spark_net::MAX_MESSAGE / 1024
            )));
        }
        Ok((node, msg))
    })
}

/// The synced fields of an object as JSON bytes (compared to find changes, sent as they are).
pub(super) fn fields_of(lua: &Lua, s: &Sent) -> LuaResult<Vec<u8>> {
    if s.sync.is_empty() {
        return Ok(Vec::new());
    }
    let ud: AnyUserData = lua.create_userdata(Obj(s.oid))?;
    let mut m = serde_json::Map::new();
    for f in &s.sync {
        let v: Value = ud.get(f.as_str())?;
        m.insert(f.clone(), encode_field(&v, f)?);
    }
    serialize_fields(m)
}

pub(super) fn serialize_fields(fields: serde_json::Map<String, Json>) -> LuaResult<Vec<u8>> {
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = serde_json::to_vec(&Json::Object(fields)).map_err(|e| rt(format!("net sync fields: {e}")))?;
    if bytes.len() > MAX_FIELD_BYTES {
        return Err(rt(format!(
            "net sync fields: {} bytes exceeds the {MAX_FIELD_BYTES}-byte limit; send large data separately",
            bytes.len()
        )));
    }
    Ok(bytes)
}

/// Host, every frame: new players get every spawn; destroyed objects are despawned; states go out at the send rate.
pub(super) fn state_header(tag: u8, tick: f64, sequence: u32) -> Vec<u8> {
    let mut m = Vec::with_capacity(1024);
    m.push(tag);
    m.extend_from_slice(&tick.to_le_bytes());
    m.extend_from_slice(&sequence.to_le_bytes());
    m.extend_from_slice(&0u16.to_le_bytes());
    m
}

pub(super) fn finish_state(m: &mut [u8], count: u16) {
    m[STATE_HEADER_BYTES - 2..STATE_HEADER_BYTES].copy_from_slice(&count.to_le_bytes());
}

/// Index (u16), incarnation (u32), parts (u8), then position 3 x i32 (mm), rotation 4 x i16, scale 3 x f32, fields (u16
/// length + JSON).
pub(super) fn encode_entry(s: &Sent, mask: u8) -> Vec<u8> {
    let mut e = Vec::with_capacity(32);
    encode_entry_header(&mut e, s.index, s.incarnation, mask);
    encode_transform(&mut e, mask, s.pos, s.rot, s.scale);
    if mask & FIELDS != 0 {
        e.extend_from_slice(&(s.fields.len() as u16).to_le_bytes());
        e.extend_from_slice(&s.fields);
    }
    e
}

pub(super) fn encode_entry_header(e: &mut Vec<u8>, index: u16, incarnation: u32, mask: u8) {
    e.extend_from_slice(&index.to_le_bytes());
    e.extend_from_slice(&incarnation.to_le_bytes());
    e.push(mask);
}

pub(super) fn encode_transform(e: &mut Vec<u8>, mask: u8, pos: [i32; 3], rot: [i16; 4], scale: Vec3) {
    if mask & POS != 0 {
        for v in pos {
            e.extend_from_slice(&v.to_le_bytes());
        }
    }
    if mask & ROT != 0 {
        for v in rot {
            e.extend_from_slice(&v.to_le_bytes());
        }
    }
    if mask & SCALE != 0 {
        for v in scale.to_array() {
            e.extend_from_slice(&v.to_le_bytes());
        }
    }
}

/// An acknowledgement entry: number, incarnation, parts (always POS | ROT), the host's pose of the object and the
/// newest move of its owner the host applied (0: none yet).
pub(super) fn encode_ack(e: &mut Vec<u8>, s: &Sent) {
    encode_entry_header(e, s.index, s.owner_epoch, POS | ROT);
    encode_transform(e, POS | ROT, s.pos, s.rot, Vec3::ONE);
    e.extend_from_slice(&s.last_owned_sequence.unwrap_or(0).to_le_bytes());
}

/// Host: tells `peer` what it applied of that client's moves, for every object the client owns. Unreliable and
/// outside the byte budget: [`ACK_ENTRY_BYTES`] per owned object per send. The chunk's sequence is not used by the
/// client (each entry names its own move).
pub(super) struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (a, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*a)
    }

    fn bytes(&mut self, n: usize) -> Option<&[u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(a)
    }
}

pub(super) struct StateEntry {
    pub(super) index: u16,
    pub(super) incarnation: u32,
    /// Absolute, in millimetres: see [`near`].
    pub(super) pos: Option<[i32; 3]>,
    pub(super) rot: Option<Quat>,
    pub(super) scale: Option<Vec3>,
    pub(super) fields: Option<serde_json::Map<String, Json>>,
    /// Acknowledgements only: the newest move of the owner the host applied (0: none yet).
    pub(super) ack: Option<u32>,
}

pub(super) struct StateChunk {
    pub(super) tag: u8,
    pub(super) tick: f64,
    pub(super) sequence: u32,
    pub(super) entries: Vec<StateEntry>,
}

pub(super) fn read_state(bytes: &[u8]) -> Option<StateChunk> {
    let mut r = Reader(bytes);
    let [tag] = r.take()?;
    let (limit, required_mask) = match tag {
        STATE_TAG => (STATE_BYTES, None),
        CORRECTION_TAG => (STATE_BYTES, Some(POS | ROT | SCALE)),
        OWNED_TAG => (spark_net::MAX_MESSAGE, Some(POS | ROT)),
        ACK_TAG => (STATE_BYTES, Some(POS | ROT)),
        _ => return None,
    };
    if bytes.len() > limit {
        return None;
    }
    let tick = f64::from_le_bytes(r.take()?);
    let sequence = u32::from_le_bytes(r.take()?);
    let count = u16::from_le_bytes(r.take()?);
    if !tick.is_finite() || tick < 0.0 || count == 0 || (tag == CORRECTION_TAG && count != 1) {
        return None;
    }
    let mut entries = Vec::new();
    for _ in 0..count {
        let index = u16::from_le_bytes(r.take()?);
        let incarnation = u32::from_le_bytes(r.take()?);
        let [mask] = r.take()?;
        if mask == 0 || mask & !ALL != 0 || required_mask.is_some_and(|required| mask != required) {
            return None;
        }
        let mut pos = None;
        let mut rot = None;
        let mut scale = None;
        let mut fields = None;
        if mask & POS != 0 {
            pos = Some([i32::from_le_bytes(r.take()?), i32::from_le_bytes(r.take()?), i32::from_le_bytes(r.take()?)]);
        }
        if mask & ROT != 0 {
            let mut q = [0f32; 4];
            for v in &mut q {
                *v = f32::from(i16::from_le_bytes(r.take()?)) / 32767.0;
            }
            let q = Quat::from_array(q).normalize();
            if !q.is_finite() {
                return None;
            }
            rot = Some(q);
        }
        if mask & SCALE != 0 {
            let s = Vec3::new(f32::from_le_bytes(r.take()?), f32::from_le_bytes(r.take()?), f32::from_le_bytes(r.take()?));
            if !s.is_finite() {
                return None;
            }
            scale = Some(s);
        }
        if mask & FIELDS != 0 {
            let len = usize::from(u16::from_le_bytes(r.take()?));
            if len > MAX_FIELD_BYTES {
                return None;
            }
            fields = Some(if len == 0 { serde_json::Map::new() } else { serde_json::from_slice(r.bytes(len)?).ok()? });
        }
        let ack = if tag == ACK_TAG { Some(u32::from_le_bytes(r.take()?)) } else { None };
        entries.push(StateEntry { index, incarnation, pos, rot, scale, fields, ack });
    }
    r.0.is_empty().then_some(StateChunk { tag, tick, sequence, entries })
}

/// Client: validate the whole chunk before changing any replica.
pub(super) fn encode_field(v: &Value, name: &str) -> LuaResult<Json> {
    if let Value::UserData(ud) = v
        && let Ok(c) = ud.borrow::<crate::types::LuaColor>()
    {
        let c = c.0;
        return Ok(json!({ "$color": [c.r, c.g, c.b, c.a] }));
    }
    crate::save::to_json_for(v, &format!("net sync field \"{name}\""), "send")
}

pub(super) fn decode_field(lua: &Lua, j: &Json) -> LuaResult<Value> {
    if let Some(c) = j.get("$color").and_then(Json::as_array)
        && j.as_object().is_some_and(|o| o.len() == 1)
    {
        let f = |i: usize| c.get(i).and_then(Json::as_f64).unwrap_or(1.0) as f32;
        let color = spark_core::Color { r: f(0), g: f(1), b: f(2), a: f(3) };
        return Ok(Value::UserData(lua.create_userdata(crate::types::LuaColor(color))?));
    }
    crate::save::json_to_lua(lua, j)
}

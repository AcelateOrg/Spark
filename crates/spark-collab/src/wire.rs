//! The bytes of the messages: small, exact (a float arrives with the same bits) and checked while reading, because the
//! other side is another computer.

use spark_core::file_tx::Revision;
use spark_core::{NodeId, doc::FileKind, doc::FileNode};
use spark_reflect::Value;

/// How deep a value may be nested.
const MAX_NESTING: usize = 64;
/// What the lists of a message may take in memory: this, and so many times its length. A value of one byte is dozens of
/// bytes here, so a message made of nothing else would fill the memory.
const ROOM: usize = 16 << 20;
const ROOM_PER_BYTE: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadMessage(pub &'static str);

impl std::fmt::Display for BadMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a message cannot be read: {}", self.0)
    }
}

pub type Read<T> = Result<T, BadMessage>;

pub struct Reader<'a> {
    bytes: &'a [u8],
    nesting: usize,
    room: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, nesting: 0, room: ROOM + bytes.len() * ROOM_PER_BYTE }
    }

    pub fn take(&mut self, count: usize) -> Read<&'a [u8]> {
        let (head, rest) = self.bytes.split_at_checked(count).ok_or(BadMessage("it ends too early"))?;
        self.bytes = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Read<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| BadMessage("it ends too early"))
    }

    /// The length of a list. Every element takes at least one byte, so a length beyond the rest is a lie.
    fn count(&mut self) -> Read<usize> {
        let count = usize::try_from(u64::get(self)?).map_err(|_| BadMessage("a list is too long"))?;
        if count > self.bytes.len() { Err(BadMessage("a list is too long")) } else { Ok(count) }
    }
}

/// Something that can be sent.
pub trait Wire: Sized {
    fn put(&self, out: &mut Vec<u8>);
    fn get(from: &mut Reader<'_>) -> Read<Self>;
}

pub fn encode(what: &impl Wire) -> Vec<u8> {
    let mut out = Vec::new();
    what.put(&mut out);
    out
}

pub fn decode<T: Wire>(bytes: &[u8]) -> Read<T> {
    let mut from = Reader::new(bytes);
    let value = T::get(&mut from)?;
    if from.bytes.is_empty() { Ok(value) } else { Err(BadMessage("there is something after its end")) }
}

impl Wire for u8 {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(*self);
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        from.take(1).map(|b| b[0])
    }
}

impl Wire for bool {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        u8::get(from).map(|b| b != 0)
    }
}

/// Seven bits a byte: most numbers are small.
impl Wire for u64 {
    fn put(&self, out: &mut Vec<u8>) {
        let mut rest = *self;
        while rest >= 0x80 {
            out.push(rest as u8 | 0x80);
            rest >>= 7;
        }
        out.push(rest as u8);
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = u8::get(from)?;
            value |= u64::from(byte & 0x7F) << shift;
            if byte < 0x80 {
                return Ok(value);
            }
        }
        Err(BadMessage("a number is too long"))
    }
}

impl Wire for u32 {
    fn put(&self, out: &mut Vec<u8>) {
        u64::from(*self).put(out);
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        u32::try_from(u64::get(from)?).map_err(|_| BadMessage("a number is too large"))
    }
}

macro_rules! plain_numbers {
    ($($t:ty),*) => {$(
        impl Wire for $t {
            fn put(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
            fn get(from: &mut Reader<'_>) -> Read<Self> {
                from.array().map(<$t>::from_le_bytes)
            }
        }
    )*};
}
plain_numbers!(i64, f32, f64);

impl<const N: usize> Wire for [f32; N] {
    fn put(&self, out: &mut Vec<u8>) {
        self.iter().for_each(|x| x.put(out));
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        let mut all = [0.0; N];
        for x in &mut all {
            *x = f32::get(from)?;
        }
        Ok(all)
    }
}

impl Wire for String {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u64).put(out);
        out.extend_from_slice(self.as_bytes());
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        let count = from.count()?;
        std::str::from_utf8(from.take(count)?).map(str::to_owned).map_err(|_| BadMessage("a text is not UTF-8"))
    }
}

impl<T: Wire> Wire for Option<T> {
    fn put(&self, out: &mut Vec<u8>) {
        self.is_some().put(out);
        if let Some(value) = self {
            value.put(out);
        }
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        if bool::get(from)? { T::get(from).map(Some) } else { Ok(None) }
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u64).put(out);
        self.iter().for_each(|x| x.put(out));
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        let count = from.count()?;
        // Not the claimed size at once: an element is larger in memory than its shortest form here.
        let mut all = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            from.room = from.room.checked_sub(size_of::<T>()).ok_or(BadMessage("it takes too much memory"))?;
            all.push(T::get(from)?);
        }
        Ok(all)
    }
}

impl<A: Wire, B: Wire> Wire for (A, B) {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out);
        self.1.put(out);
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        Ok((A::get(from)?, B::get(from)?))
    }
}

impl Wire for NodeId {
    fn put(&self, out: &mut Vec<u8>) {
        self.as_str().to_owned().put(out);
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        // The key of a node inside a prefab is a path of ids.
        NodeId::path(&String::get(from)?).map_err(|_| BadMessage("a node id is not valid"))
    }
}

impl Wire for Revision {
    fn put(&self, out: &mut Vec<u8>) {
        self.to_string().put(out);
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        String::get(from)?.parse().map_err(BadMessage)
    }
}

impl Wire for FileKind {
    fn put(&self, out: &mut Vec<u8>) {
        (*self == FileKind::Prefab).put(out);
    }
    fn get(from: &mut Reader<'_>) -> Read<Self> {
        Ok(if bool::get(from)? { FileKind::Prefab } else { FileKind::Scene })
    }
}

impl Wire for Value {
    fn put(&self, out: &mut Vec<u8>) {
        let tag = match self {
            Value::None => 0u8,
            Value::Bool(_) => 1,
            Value::Int(_) => 2,
            Value::Float(_) => 3,
            Value::Str(_) => 4,
            Value::Vec2(_) => 5,
            Value::Vec3(_) => 6,
            Value::Vec4(_) => 7,
            Value::Color(_) => 8,
            Value::Enum { .. } => 9,
            Value::List(_) => 10,
            Value::Map(_) => 11,
            Value::NodeRef(_) => 12,
            Value::Asset(_) => 13,
        };
        out.push(tag);
        match self {
            Value::None => {}
            Value::Bool(x) => x.put(out),
            Value::Int(x) => x.put(out),
            Value::Float(x) => x.put(out),
            Value::Str(x) | Value::NodeRef(x) | Value::Asset(x) => x.put(out),
            Value::Vec2(x) => x.put(out),
            Value::Vec3(x) => x.put(out),
            Value::Vec4(x) | Value::Color(x) => x.put(out),
            Value::Enum { variant, fields } => {
                variant.put(out);
                fields.put(out);
            }
            Value::List(x) => x.put(out),
            Value::Map(x) => x.put(out),
        }
    }

    fn get(from: &mut Reader<'_>) -> Read<Self> {
        if from.nesting >= MAX_NESTING {
            return Err(BadMessage("a value is nested too deeply"));
        }
        from.nesting += 1;
        let value = match u8::get(from)? {
            0 => Value::None,
            1 => Value::Bool(bool::get(from)?),
            2 => Value::Int(i64::get(from)?),
            3 => Value::Float(f64::get(from)?),
            4 => Value::Str(String::get(from)?),
            5 => Value::Vec2(<[f32; 2]>::get(from)?),
            6 => Value::Vec3(<[f32; 3]>::get(from)?),
            7 => Value::Vec4(<[f32; 4]>::get(from)?),
            8 => Value::Color(<[f32; 4]>::get(from)?),
            9 => Value::Enum { variant: String::get(from)?, fields: Vec::get(from)? },
            10 => Value::List(Vec::get(from)?),
            11 => Value::Map(Vec::get(from)?),
            12 => Value::NodeRef(String::get(from)?),
            13 => Value::Asset(String::get(from)?),
            _ => return Err(BadMessage("a value has an unknown type")),
        };
        from.nesting -= 1;
        Ok(value)
    }
}

/// Without `member` and `replaced_components`: those describe a live world, not a file.
impl Wire for FileNode {
    fn put(&self, out: &mut Vec<u8>) {
        self.id.put(out);
        self.parent.put(out);
        self.parent_in.put(out);
        self.name.put(out);
        self.visible.put(out);
        self.prefab.put(out);
        self.tags.put(out);
        self.components.put(out);
        self.overrides.put(out);
    }

    fn get(from: &mut Reader<'_>) -> Read<Self> {
        let id = NodeId::get(from)?;
        if NodeId::new(id.as_str()).is_err() {
            return Err(BadMessage("a node id is not valid"));
        }
        Ok(FileNode {
            id,
            parent: Wire::get(from)?,
            parent_in: Wire::get(from)?,
            name: Wire::get(from)?,
            visible: Wire::get(from)?,
            prefab: Wire::get(from)?,
            tags: Wire::get(from)?,
            components: Wire::get(from)?,
            overrides: Wire::get(from)?,
            member: None,
            replaced_components: Vec::new(),
        })
    }
}

/// [`Wire`] for a struct, field by field.
macro_rules! wire_struct {
    ($name:ident { $($field:ident),* $(,)? }) => {
        impl $crate::wire::Wire for $name {
            fn put(&self, out: &mut Vec<u8>) {
                $( $crate::wire::Wire::put(&self.$field, out); )*
            }
            fn get(from: &mut $crate::wire::Reader<'_>) -> $crate::wire::Read<Self> {
                Ok(Self { $( $field: $crate::wire::Wire::get(from)? ),* })
            }
        }
    };
}

/// [`Wire`] for an enum: a number for the variant, then its fields.
macro_rules! wire_enum {
    ($name:ident { $($tag:literal => $variant:ident $({ $($field:ident),* $(,)? })?),* $(,)? }) => {
        impl $crate::wire::Wire for $name {
            fn put(&self, out: &mut Vec<u8>) {
                match self {
                    $( Self::$variant $({ $($field),* })? => {
                        out.push($tag);
                        $( $( $crate::wire::Wire::put($field, out); )* )?
                    } )*
                }
            }
            fn get(from: &mut $crate::wire::Reader<'_>) -> $crate::wire::Read<Self> {
                match <u8 as $crate::wire::Wire>::get(from)? {
                    $( $tag => Ok(Self::$variant $({ $($field: $crate::wire::Wire::get(from)?),* })?), )*
                    _ => Err($crate::wire::BadMessage("it has an unknown kind")),
                }
            }
        }
    };
}
pub(crate) use {wire_enum, wire_struct};

//! Bedrock NBT.
//!
//! Bedrock uses two encodings of the same tag tree:
//!
//! * [`Flavor::LittleEndian`]: fixed-width little-endian numbers and `u16`
//!   string lengths. Used in LevelDB values, `level.dat` and `.mcstructure`.
//! * [`Flavor::Network`]: `Int` and `Long` are zig-zag varints, string lengths
//!   are unsigned varints, list/array lengths are zig-zag varint32. Used
//!   inside packets.
//!
//! Compounds keep their insertion order, because some Bedrock values (block
//! state hashes, for one) depend on the exact bytes written.

mod read;
mod write;

pub use read::{Reader, from_bytes, from_bytes_multiple};
pub use write::{to_bytes, write_root};

use thiserror::Error;

/// Maximum nesting depth accepted when reading (the game itself uses 512).
pub const MAX_DEPTH: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    LittleEndian,
    Network,
}

#[derive(Debug, Error, PartialEq)]
pub enum Error {
    #[error("unexpected end of data")]
    Eof,
    #[error("unknown tag type {0}")]
    UnknownTag(u8),
    #[error("root tag must be a compound or list, found type {0}")]
    BadRoot(u8),
    #[error("nesting deeper than {MAX_DEPTH}")]
    TooDeep,
    #[error("negative or oversized length {0}")]
    BadLength(i64),
    #[error("string is not valid UTF-8")]
    BadUtf8,
    #[error("varint is too long")]
    VarIntTooLong,
    #[error("list elements must all be of type {expected}, found {found}")]
    MixedList { expected: u8, found: u8 },
}

pub type Result<T> = std::result::Result<T, Error>;

/// An NBT tag.
#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(List),
    Compound(Compound),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

/// A homogeneous list. `element_type` is kept so empty lists round-trip.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct List {
    pub element_type: u8,
    pub items: Vec<Tag>,
}

/// An ordered compound.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Compound {
    entries: Vec<(String, Tag)>,
}

pub mod tag_id {
    pub const END: u8 = 0;
    pub const BYTE: u8 = 1;
    pub const SHORT: u8 = 2;
    pub const INT: u8 = 3;
    pub const LONG: u8 = 4;
    pub const FLOAT: u8 = 5;
    pub const DOUBLE: u8 = 6;
    pub const BYTE_ARRAY: u8 = 7;
    pub const STRING: u8 = 8;
    pub const LIST: u8 = 9;
    pub const COMPOUND: u8 = 10;
    pub const INT_ARRAY: u8 = 11;
    pub const LONG_ARRAY: u8 = 12;
}

impl Tag {
    pub fn id(&self) -> u8 {
        use tag_id::*;
        match self {
            Tag::Byte(_) => BYTE,
            Tag::Short(_) => SHORT,
            Tag::Int(_) => INT,
            Tag::Long(_) => LONG,
            Tag::Float(_) => FLOAT,
            Tag::Double(_) => DOUBLE,
            Tag::ByteArray(_) => BYTE_ARRAY,
            Tag::String(_) => STRING,
            Tag::List(_) => LIST,
            Tag::Compound(_) => COMPOUND,
            Tag::IntArray(_) => INT_ARRAY,
            Tag::LongArray(_) => LONG_ARRAY,
        }
    }

    pub fn as_compound(&self) -> Option<&Compound> {
        match self {
            Tag::Compound(c) => Some(c),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Tag::String(s) => Some(s),
            _ => None,
        }
    }

    /// Integer value of any integral tag, widened to i64.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Tag::Byte(v) => Some(v.into()),
            Tag::Short(v) => Some(v.into()),
            Tag::Int(v) => Some(v.into()),
            Tag::Long(v) => Some(v),
            _ => None,
        }
    }
}

impl Compound {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &str) -> Option<&Tag> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Inserts or replaces, keeping the original position on replace.
    pub fn insert(&mut self, key: impl Into<String>, value: Tag) {
        let key = key.into();
        if let Some(slot) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            self.entries.push((key, value));
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Tag)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Tag::as_str)
    }

    pub fn get_compound(&self, key: &str) -> Option<&Compound> {
        self.get(key).and_then(Tag::as_compound)
    }

    pub fn get_i64(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(Tag::as_i64)
    }
}

impl FromIterator<(String, Tag)> for Compound {
    fn from_iter<I: IntoIterator<Item = (String, Tag)>>(iter: I) -> Self {
        let mut c = Compound::new();
        for (k, v) in iter {
            c.insert(k, v);
        }
        c
    }
}

#[cfg(test)]
mod tests;

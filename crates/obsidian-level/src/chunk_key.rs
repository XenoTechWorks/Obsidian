//! LevelDB keys of chunk records.

use obsidian_core::{ChunkPos, Dimension};

/// Chunk record tags (the byte after the position).
pub mod tag {
    pub const DATA_3D: u8 = 0x2b;
    pub const VERSION: u8 = 0x2c;
    pub const DATA_2D: u8 = 0x2d;
    pub const DATA_2D_LEGACY: u8 = 0x2e;
    pub const SUBCHUNK_PREFIX: u8 = 0x2f;
    pub const LEGACY_TERRAIN: u8 = 0x30;
    pub const BLOCK_ENTITY: u8 = 0x31;
    pub const ENTITY: u8 = 0x32;
    pub const PENDING_TICKS: u8 = 0x33;
    pub const BIOME_STATE: u8 = 0x35;
    pub const FINALIZED_STATE: u8 = 0x36;
    pub const BORDER_BLOCKS: u8 = 0x38;
    pub const HARDCODED_SPAWNERS: u8 = 0x39;
    pub const RANDOM_TICKS: u8 = 0x3a;
    pub const CHECKSUMS: u8 = 0x3b;
    pub const GENERATION_SEED: u8 = 0x3f;
    pub const BLENDING_BIOME_HEIGHT: u8 = 0x40;
    pub const BLENDING_DATA: u8 = 0x41;
    pub const ACTOR_DIGEST_VERSION: u8 = 0x42;
    pub const LEGACY_VERSION: u8 = 0x76;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkKey {
    pub pos: ChunkPos,
    pub dimension: Dimension,
    pub tag: u8,
    /// Only for `SubChunkPrefix` records.
    pub subchunk: Option<i8>,
}

impl ChunkKey {
    pub fn new(pos: ChunkPos, dimension: Dimension, tag: u8) -> Self {
        Self { pos, dimension, tag, subchunk: None }
    }

    pub fn subchunk(pos: ChunkPos, dimension: Dimension, y: i8) -> Self {
        Self { pos, dimension, tag: tag::SUBCHUNK_PREFIX, subchunk: Some(y) }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut k = Vec::with_capacity(14);
        k.extend_from_slice(&self.pos.x.to_le_bytes());
        k.extend_from_slice(&self.pos.z.to_le_bytes());
        if self.dimension != Dimension::Overworld {
            k.extend_from_slice(&self.dimension.id().to_le_bytes());
        }
        k.push(self.tag);
        if let Some(y) = self.subchunk {
            k.push(y as u8);
        }
        k
    }

    /// Parses a chunk key. Named records (which may happen to have a chunk
    /// key's length) are told apart by requiring a known tag byte.
    pub fn parse(key: &[u8]) -> Option<Self> {
        let i32_at = |o: usize| i32::from_le_bytes(key[o..o + 4].try_into().unwrap());
        let (dimension, tag_at) = match key.len() {
            9 | 10 => (Dimension::Overworld, 8),
            13 | 14 => (Dimension::from_id(i32_at(8))?, 12),
            _ => return None,
        };
        let t = key[tag_at];
        if !(0x2b..=0x42).contains(&t) && t != tag::LEGACY_VERSION {
            return None;
        }
        let subchunk = match (t == tag::SUBCHUNK_PREFIX, key.len() - tag_at) {
            (true, 2) => Some(key[tag_at + 1] as i8),
            (false, 1) => None,
            _ => return None,
        };
        Some(Self { pos: ChunkPos::new(i32_at(0), i32_at(4)), dimension, tag: t, subchunk })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        for k in [
            ChunkKey::new(ChunkPos::new(-1, 5), Dimension::Overworld, tag::VERSION),
            ChunkKey::subchunk(ChunkPos::new(3, -7), Dimension::Overworld, -4),
            ChunkKey::subchunk(ChunkPos::new(0, 0), Dimension::Nether, 7),
            ChunkKey::new(ChunkPos::new(i32::MIN, i32::MAX), Dimension::End, tag::DATA_3D),
        ] {
            assert_eq!(ChunkKey::parse(&k.encode()), Some(k));
        }
        assert_eq!(ChunkKey::subchunk(ChunkPos::new(1, 2), Dimension::Overworld, -1).encode(), [1, 0, 0, 0, 2, 0, 0, 0, 0x2f, 0xff]);
        assert_eq!(ChunkKey::parse(b"~local_player"), None);
    }
}

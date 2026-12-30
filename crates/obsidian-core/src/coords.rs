//! World coordinates.
//!
//! Bedrock uses a right-handed system with +Y up, +X east and +Z south.
//! Chunks are 16x16 columns; sub-chunks are 16x16x16 cubes addressed by a
//! signed Y index (block Y >> 4), so Overworld sub-chunks run from -4 to 19.

use glam::IVec3;

/// An absolute block position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    pub fn chunk(self) -> ChunkPos {
        ChunkPos { x: self.x >> 4, z: self.z >> 4 }
    }

    pub fn subchunk_y(self) -> i8 {
        (self.y >> 4) as i8
    }

    /// Position within its sub-chunk (each component 0..16).
    pub fn local(self) -> LocalPos {
        LocalPos::new((self.x & 15) as u8, (self.y & 15) as u8, (self.z & 15) as u8)
    }

    pub fn offset(self, dx: i32, dy: i32, dz: i32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.z + dz)
    }

    pub fn as_ivec3(self) -> IVec3 {
        IVec3::new(self.x, self.y, self.z)
    }
}

/// A chunk column position (block coordinates divided by 16, floored).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChunkPos {
    pub x: i32,
    pub z: i32,
}

impl ChunkPos {
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    /// The chunk containing a world-space point.
    pub fn containing(x: f64, z: f64) -> Self {
        Self::new((x.floor() as i32) >> 4, (z.floor() as i32) >> 4)
    }

    pub fn min_block_x(self) -> i32 {
        self.x << 4
    }

    pub fn min_block_z(self) -> i32 {
        self.z << 4
    }

    pub fn offset(self, dx: i32, dz: i32) -> Self {
        Self::new(self.x + dx, self.z + dz)
    }

    /// Chebyshev (square) distance, which is how Bedrock's chunk radius is shaped.
    pub fn chebyshev(self, other: Self) -> i32 {
        (self.x - other.x).abs().max((self.z - other.z).abs())
    }
}

/// A sub-chunk position: chunk column plus signed sub-chunk Y index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SubChunkPos {
    pub chunk: ChunkPos,
    pub y: i8,
}

impl SubChunkPos {
    pub fn min_block(self) -> BlockPos {
        BlockPos::new(self.chunk.min_block_x(), i32::from(self.y) << 4, self.chunk.min_block_z())
    }
}

/// A position inside a 16x16x16 sub-chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LocalPos {
    pub x: u8,
    pub y: u8,
    pub z: u8,
}

impl LocalPos {
    pub const fn new(x: u8, y: u8, z: u8) -> Self {
        debug_assert!(x < 16 && y < 16 && z < 16);
        Self { x, y, z }
    }

    /// Index in Bedrock's sub-chunk block order: X-major, then Z, then Y
    /// (`x << 8 | z << 4 | y`). Disk and network storage use this order, so
    /// in-memory storage does too and needs no reordering on load.
    pub const fn index(self) -> usize {
        ((self.x as usize) << 8) | ((self.z as usize) << 4) | self.y as usize
    }

    pub const fn from_index(i: usize) -> Self {
        Self { x: ((i >> 8) & 15) as u8, z: ((i >> 4) & 15) as u8, y: (i & 15) as u8 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_coordinates_floor() {
        let p = BlockPos::new(-1, -64, -17);
        assert_eq!(p.chunk(), ChunkPos::new(-1, -2));
        assert_eq!(p.subchunk_y(), -4);
        assert_eq!(p.local(), LocalPos::new(15, 0, 15));
        assert_eq!(ChunkPos::containing(-0.5, 15.9), ChunkPos::new(-1, 0));
    }

    #[test]
    fn local_index_roundtrip() {
        for i in 0..4096 {
            assert_eq!(LocalPos::from_index(i).index(), i);
        }
        assert_eq!(LocalPos::new(1, 0, 0).index(), 256);
        assert_eq!(LocalPos::new(0, 0, 1).index(), 16);
        assert_eq!(LocalPos::new(0, 1, 0).index(), 1);
    }

    #[test]
    fn dimension_extents() {
        assert_eq!(Dimension::Overworld.min_subchunk(), -4);
        assert_eq!(Dimension::Overworld.subchunk_count(), 24);
        assert_eq!(Dimension::Nether.max_y(), 128);
    }

    use crate::Dimension;
}

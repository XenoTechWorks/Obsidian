//! Sub-chunks and chunk columns.

use obsidian_core::{BlockPos, ChunkPos, Dimension, LocalPos};

use crate::{BlockId, PalettedStorage};

/// A 16x16x16 section with one or more storage layers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubChunk {
    /// Layer 0 is the block itself; layer 1 holds the liquid of waterlogged
    /// blocks. Bedrock allows more layers, so this is a list.
    layers: Vec<PalettedStorage>,
}

impl SubChunk {
    pub fn empty() -> Self {
        Self { layers: vec![PalettedStorage::uniform(BlockId::AIR)] }
    }

    pub fn from_layers(mut layers: Vec<PalettedStorage>) -> Self {
        if layers.is_empty() {
            layers.push(PalettedStorage::uniform(BlockId::AIR));
        }
        Self { layers }
    }

    pub fn layers(&self) -> &[PalettedStorage] {
        &self.layers
    }

    #[inline]
    pub fn block(&self, pos: LocalPos) -> BlockId {
        self.layers[0].get(pos)
    }

    #[inline]
    pub fn block_index(&self, i: usize) -> BlockId {
        self.layers[0].get_index(i)
    }

    /// Block in a given layer, air if the layer does not exist.
    pub fn layer_block(&self, layer: usize, pos: LocalPos) -> BlockId {
        self.layers.get(layer).map_or(BlockId::AIR, |l| l.get(pos))
    }

    pub fn set_block(&mut self, pos: LocalPos, block: BlockId) {
        self.layers[0].set(pos, block);
    }

    pub fn set_layer_block(&mut self, layer: usize, pos: LocalPos, block: BlockId) {
        while self.layers.len() <= layer {
            self.layers.push(PalettedStorage::uniform(BlockId::AIR));
        }
        self.layers[layer].set(pos, block);
    }

    /// True if every layer is entirely air.
    pub fn is_empty(&self) -> bool {
        self.layers.iter().all(|l| l.is_all(BlockId::AIR))
    }
}

/// A full-height column of sub-chunks.
#[derive(Clone, Debug)]
pub struct ChunkColumn {
    pos: ChunkPos,
    dimension: Dimension,
    /// Index 0 is the dimension's lowest sub-chunk. `None` means all air.
    subchunks: Vec<Option<Box<SubChunk>>>,
    /// Biome ids per sub-chunk, same indexing. `None` means unknown (the
    /// source had no biome data for that section).
    biomes: Vec<Option<Box<PalettedStorage<u32>>>>,
}

impl ChunkColumn {
    pub fn new(pos: ChunkPos, dimension: Dimension) -> Self {
        Self { pos, dimension, subchunks: vec![None; dimension.subchunk_count()], biomes: vec![None; dimension.subchunk_count()] }
    }

    pub fn pos(&self) -> ChunkPos {
        self.pos
    }

    pub fn dimension(&self) -> Dimension {
        self.dimension
    }

    fn slot(&self, subchunk_y: i8) -> Option<usize> {
        let i = i32::from(subchunk_y) - i32::from(self.dimension.min_subchunk());
        (0..self.subchunks.len() as i32).contains(&i).then_some(i as usize)
    }

    pub fn subchunk(&self, subchunk_y: i8) -> Option<&SubChunk> {
        self.slot(subchunk_y).and_then(|i| self.subchunks[i].as_deref())
    }

    /// Mutable access, creating an empty sub-chunk if needed. `None` if the Y
    /// index is outside the dimension.
    pub fn subchunk_mut(&mut self, subchunk_y: i8) -> Option<&mut SubChunk> {
        let i = self.slot(subchunk_y)?;
        Some(self.subchunks[i].get_or_insert_with(|| Box::new(SubChunk::empty())))
    }

    pub fn set_subchunk(&mut self, subchunk_y: i8, sub: Option<SubChunk>) -> bool {
        match self.slot(subchunk_y) {
            Some(i) => {
                self.subchunks[i] = sub.filter(|s| !s.is_empty()).map(Box::new);
                true
            }
            None => false,
        }
    }

    /// Iterates (sub-chunk Y, sub-chunk) for non-empty sub-chunks.
    pub fn subchunks(&self) -> impl Iterator<Item = (i8, &SubChunk)> {
        let min = self.dimension.min_subchunk();
        self.subchunks.iter().enumerate().filter_map(move |(i, s)| s.as_deref().map(|s| (min + i as i8, s)))
    }

    /// Sets a sub-chunk's biome storage. Returns false if Y is out of range.
    pub fn set_biomes(&mut self, subchunk_y: i8, biomes: Option<PalettedStorage<u32>>) -> bool {
        match self.slot(subchunk_y) {
            Some(i) => {
                self.biomes[i] = biomes.map(Box::new);
                true
            }
            None => false,
        }
    }

    pub fn biomes(&self, subchunk_y: i8) -> Option<&PalettedStorage<u32>> {
        self.slot(subchunk_y).and_then(|i| self.biomes[i].as_deref())
    }

    /// Biome id at an absolute position, if known.
    pub fn biome(&self, pos: BlockPos) -> Option<u32> {
        self.biomes(pos.subchunk_y()).map(|b| b.get(pos.local()))
    }

    /// Block at an absolute position inside this column (X/Z are wrapped).
    pub fn block(&self, pos: BlockPos) -> BlockId {
        self.subchunk(pos.subchunk_y()).map_or(BlockId::AIR, |s| s.block(pos.local()))
    }

    pub fn set_block(&mut self, pos: BlockPos, block: BlockId) -> bool {
        match self.subchunk_mut(pos.subchunk_y()) {
            Some(s) => {
                s.set_block(pos.local(), block);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_addressing() {
        let mut c = ChunkColumn::new(ChunkPos::new(-1, 2), Dimension::Overworld);
        let p = BlockPos::new(-3, -64, 40);
        assert!(c.set_block(p, BlockId(7)));
        assert_eq!(c.block(p), BlockId(7));
        assert!(!c.set_block(BlockPos::new(0, 320, 0), BlockId(1)));
        assert!(!c.set_block(BlockPos::new(0, -65, 0), BlockId(1)));
        assert_eq!(c.subchunks().map(|(y, _)| y).collect::<Vec<_>>(), vec![-4]);
    }
}

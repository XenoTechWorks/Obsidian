//! The set of loaded chunk columns.

use std::collections::HashMap;
use std::sync::Arc;

use obsidian_core::{BlockPos, ChunkPos, Dimension};

use crate::{BlockId, ChunkColumn};

/// Loaded columns of one dimension. Columns are behind `Arc` so meshing and
/// saving threads can hold snapshots while the main thread edits: editing a
/// shared column clones it first (copy-on-write).
pub struct ChunkMap {
    dimension: Dimension,
    columns: HashMap<ChunkPos, Arc<ChunkColumn>>,
}

impl ChunkMap {
    pub fn new(dimension: Dimension) -> Self {
        Self { dimension, columns: HashMap::new() }
    }

    pub fn dimension(&self) -> Dimension {
        self.dimension
    }

    pub fn insert(&mut self, column: ChunkColumn) -> Arc<ChunkColumn> {
        assert_eq!(column.dimension(), self.dimension, "column from another dimension");
        let c = Arc::new(column);
        self.columns.insert(c.pos(), c.clone());
        c
    }

    pub fn remove(&mut self, pos: ChunkPos) -> Option<Arc<ChunkColumn>> {
        self.columns.remove(&pos)
    }

    pub fn get(&self, pos: ChunkPos) -> Option<&Arc<ChunkColumn>> {
        self.columns.get(&pos)
    }

    pub fn contains(&self, pos: ChunkPos) -> bool {
        self.columns.contains_key(&pos)
    }

    pub fn len(&self) -> usize {
        self.columns.len()
    }

    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }

    pub fn positions(&self) -> impl Iterator<Item = ChunkPos> + '_ {
        self.columns.keys().copied()
    }

    pub fn block(&self, pos: BlockPos) -> BlockId {
        self.columns.get(&pos.chunk()).map_or(BlockId::AIR, |c| c.block(pos))
    }

    /// Sets a block in a loaded column. Returns false if the column is not
    /// loaded or Y is out of range.
    pub fn set_block(&mut self, pos: BlockPos, block: BlockId) -> bool {
        match self.columns.get_mut(&pos.chunk()) {
            Some(c) => Arc::make_mut(c).set_block(pos, block),
            None => false,
        }
    }
}

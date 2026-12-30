//! The in-memory world model.
//!
//! Layout mirrors Bedrock so loading and sending chunks needs no reshaping:
//!
//! * a [`ChunkColumn`] holds one [`SubChunk`] per 16 blocks of height;
//! * a sub-chunk holds one or more [`PalettedStorage`] layers (layer 0 is the
//!   block, layer 1 is the waterlogging liquid);
//! * storages pack palette indices into `u32` words without spanning word
//!   boundaries, using the bit widths Bedrock allows, in `x, z, y` order.
//!
//! Blocks are identified by [`BlockId`]s, which are engine-local handles to
//! interned [`BlockState`]s. They are **not** Bedrock network runtime ids;
//! those are mapped at the protocol boundary.

pub mod block;
pub mod chunk;
pub mod generator;
pub mod map;
pub mod palette;
pub mod shape;

pub use block::{BlockId, BlockRegistry, BlockState, StateValue};
pub use chunk::{ChunkColumn, SubChunk};
pub use map::ChunkMap;
pub use palette::PalettedStorage;
pub use shape::BlockShape;

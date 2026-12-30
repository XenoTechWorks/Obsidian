//! Shared types for the Obsidian engine.
//!
//! This crate is deliberately small and dependency-light: every other crate
//! depends on it, so anything here is a contract for the whole engine.

pub mod coords;
pub mod dimension;
pub mod version;

pub use coords::{BlockPos, ChunkPos, LocalPos, SubChunkPos};
pub use dimension::Dimension;
